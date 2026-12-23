//! Bytes of media resources for the decoder: local files, `data:` and `blob:`
//! content, and HTTP downloads in ranges.
//!
//! A video is not downloaded as a whole. [`RangeSource`] asks for the pieces the
//! decoder reads (HTTP Range, RFC 9110 §14) and a few after them, and keeps a
//! limited number in memory. Servers without range support get one full request.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use sinter_media::ByteSource;

/// Size of a requested piece.
const CHUNK: u64 = 512 * 1024;
/// Pieces requested after the one being read.
const AHEAD: u64 = 4;
/// Pieces kept in memory.
const KEEP: usize = 48;

/// What a range request brought.
#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub status: u16,
    /// The `Content-Range` header.
    pub content_range: Option<String>,
    pub body: Vec<u8>,
}

/// Requests bytes `from..=to` of the resource (blocking).
pub type FetchRange = dyn Fn(u64, u64) -> Result<Reply, String> + Send + Sync;

/// `(first, total)` of a `Content-Range: bytes first-last/total` value.
fn parse_content_range(v: &str) -> Option<(u64, u64)> {
    let (range, total) = v.trim().strip_prefix("bytes")?.trim().split_once('/')?;
    let (first, _) = range.split_once('-')?;
    Some((first.trim().parse().ok()?, total.trim().parse().ok()?))
}

#[derive(Debug)]
enum Chunk {
    Loading,
    Ready(Arc<Vec<u8>>),
    Failed(String),
}

#[derive(Debug, Default)]
struct Chunks {
    by_index: HashMap<u64, Chunk>,
    /// Loaded pieces, least recently used first.
    used: Vec<u64>,
}

struct Shared {
    fetch: Box<FetchRange>,
    size: u64,
    chunks: Mutex<Chunks>,
    loaded: Condvar,
}

/// A resource downloaded piece by piece.
struct RangeSource(Arc<Shared>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Chunks> {
        self.chunks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn length_of(&self, index: u64) -> u64 {
        CHUNK.min(self.size - index * CHUNK)
    }

    /// Downloads piece `index`, which is marked as loading.
    fn load(&self, index: u64) {
        let from = index * CHUNK;
        let want = self.length_of(index);
        let result = (self.fetch)(from, from + want - 1).and_then(|r| {
            let range = r.content_range.as_deref().and_then(parse_content_range);
            if r.status != 206 || range != Some((from, self.size)) || r.body.len() as u64 != want {
                return Err(format!(
                    "the server sent a wrong range (status {})",
                    r.status
                ));
            }
            Ok(r.body)
        });
        let mut chunks = self.lock();
        let chunk = match result {
            Ok(body) => {
                chunks.used.push(index);
                Chunk::Ready(Arc::new(body))
            }
            Err(e) => Chunk::Failed(e),
        };
        chunks.by_index.insert(index, chunk);
        while chunks.used.len() > KEEP {
            let oldest = chunks.used.remove(0);
            chunks.by_index.remove(&oldest);
        }
        drop(chunks);
        self.loaded.notify_all();
    }
}

impl RangeSource {
    /// Starts loading piece `index` unless it is there or on its way.
    fn request(&self, chunks: &mut Chunks, index: u64) {
        if index * CHUNK >= self.0.size || chunks.by_index.contains_key(&index) {
            return;
        }
        chunks.by_index.insert(index, Chunk::Loading);
        let shared = Arc::clone(&self.0);
        std::thread::spawn(move || shared.load(index));
    }
}

impl ByteSource for RangeSource {
    fn size(&self) -> u64 {
        self.0.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if offset >= self.0.size || buf.is_empty() {
            return Ok(0);
        }
        let index = offset / CHUNK;
        let mut chunks = self.0.lock();
        // A piece that failed is asked for again when it is needed again.
        if let Some(Chunk::Failed(_)) = chunks.by_index.get(&index) {
            chunks.by_index.remove(&index);
        }
        let data = loop {
            self.request(&mut chunks, index);
            match &chunks.by_index[&index] {
                Chunk::Ready(data) => break Arc::clone(data),
                Chunk::Failed(e) => return Err(io::Error::other(e.clone())),
                Chunk::Loading => {
                    chunks = self
                        .0
                        .loaded
                        .wait(chunks)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
        };
        chunks.used.retain(|&i| i != index);
        chunks.used.push(index);
        for next in index + 1..=index + AHEAD {
            self.request(&mut chunks, next);
        }
        drop(chunks);
        let start = (offset - index * CHUNK) as usize;
        let n = buf.len().min(data.len() - start);
        buf[..n].copy_from_slice(&data[start..start + n]);
        Ok(n)
    }
}

/// Opens an HTTP resource whose ranges `fetch` requests.
pub fn open_ranges(fetch: Box<FetchRange>) -> Result<Arc<dyn ByteSource>, String> {
    let first = fetch(0, CHUNK - 1)?;
    match first.status {
        // No range support: the body is the whole resource.
        200 => Ok(Arc::new(first.body)),
        206 => {
            let (from, size) = first
                .content_range
                .as_deref()
                .and_then(parse_content_range)
                .ok_or("the server did not say which range it sent")?;
            if from != 0 || first.body.len() as u64 != CHUNK.min(size) {
                return Err("the server sent a wrong range".to_owned());
            }
            if size <= CHUNK {
                return Ok(Arc::new(first.body));
            }
            let mut chunks = Chunks::default();
            chunks.used.push(0);
            chunks
                .by_index
                .insert(0, Chunk::Ready(Arc::new(first.body)));
            Ok(Arc::new(RangeSource(Arc::new(Shared {
                fetch,
                size,
                chunks: Mutex::new(chunks),
                loaded: Condvar::new(),
            }))))
        }
        s => Err(format!("HTTP {s}")),
    }
}

/// A local file.
struct FileSource {
    file: Mutex<std::fs::File>,
    size: u64,
}

impl ByteSource for FileSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        use io::{Read, Seek};
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        file.seek(io::SeekFrom::Start(offset))?;
        file.read(buf)
    }
}

pub fn open_file(path: &std::path::Path) -> io::Result<Arc<dyn ByteSource>> {
    let file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    Ok(Arc::new(FileSource {
        file: Mutex::new(file),
        size,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Log = Arc<Mutex<Vec<(u64, u64)>>>;

    /// A server with `size` bytes that logs the ranges asked for.
    fn server(size: u64) -> (Box<FetchRange>, Log) {
        let log = Log::default();
        let seen = Arc::clone(&log);
        let fetch = move |from: u64, to: u64| {
            seen.lock().unwrap().push((from, to));
            let to = to.min(size - 1);
            Ok(Reply {
                status: 206,
                content_range: Some(format!("bytes {from}-{to}/{size}")),
                body: (from..=to).map(|i| (i % 251) as u8).collect(),
            })
        };
        (Box::new(fetch), log)
    }

    fn read(s: &dyn ByteSource, at: u64, len: usize) -> Vec<u8> {
        let mut out = vec![0; len];
        let mut done = 0;
        while done < len {
            match s.read_at(at + done as u64, &mut out[done..]).unwrap() {
                0 => break,
                n => done += n,
            }
        }
        out.truncate(done);
        out
    }

    #[test]
    fn content_range_values() {
        assert_eq!(parse_content_range("bytes 0-99/1234"), Some((0, 1234)));
        assert_eq!(parse_content_range("bytes 0-99/*"), None);
        assert_eq!(parse_content_range("bytes */1234"), None);
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }

    #[test]
    fn far_reads_skip_what_is_between() {
        let size = 100 * CHUNK + 10;
        let (fetch, log) = server(size);
        let s = open_ranges(fetch).unwrap();
        assert_eq!(s.size(), size);
        // Across a piece boundary, and the short last piece.
        let at = 90 * CHUNK - 5;
        let want: Vec<u8> = (at..at + 20).map(|i| (i % 251) as u8).collect();
        assert_eq!(read(&*s, at, 20), want);
        assert_eq!(read(&*s, size - 4, 100).len(), 4);
        assert!(read(&*s, size + 5, 10).is_empty());
        let log = log.lock().unwrap();
        assert!(log.iter().all(|&(from, _)| from == 0 || from >= 89 * CHUNK));
        let mut once = log.clone();
        once.sort_unstable();
        once.dedup();
        assert_eq!(once.len(), log.len(), "nothing is downloaded twice");
    }

    #[test]
    fn memory_is_limited() {
        let (fetch, _) = server(200 * CHUNK);
        let shared = Arc::new(Shared {
            fetch,
            size: 200 * CHUNK,
            chunks: Mutex::default(),
            loaded: Condvar::new(),
        });
        let s = RangeSource(Arc::clone(&shared));
        for i in 0..150 {
            read(&s, i * CHUNK, 1);
        }
        assert!(shared.lock().used.len() <= KEEP + AHEAD as usize);
        assert_eq!(read(&s, 7, 1), [7], "a dropped piece is loaded again");
    }

    #[test]
    fn servers_without_ranges_and_errors() {
        let reply = |status, body: &[u8]| {
            let body = body.to_vec();
            open_ranges(Box::new(move |_, _| {
                Ok(Reply {
                    status,
                    content_range: None,
                    body: body.clone(),
                })
            }))
        };
        assert_eq!(read(&*reply(200, b"whole").unwrap(), 1, 9), b"hole");
        assert!(reply(404, b"").is_err_and(|e| e.contains("404")));
        assert!(reply(206, b"x").is_err());
        assert!(open_ranges(Box::new(|_, _| Err("offline".into()))).is_err());
    }

    #[test]
    fn a_resource_that_changes_midway_is_an_error() {
        let s = open_ranges(Box::new(|from, to| {
            let size = if from == 0 { 10 * CHUNK } else { 9 * CHUNK };
            Ok(Reply {
                status: 206,
                content_range: Some(format!("bytes {from}-{to}/{size}")),
                body: vec![0; (to - from + 1) as usize],
            })
        }))
        .unwrap();
        assert!(s.read_at(3 * CHUNK, &mut [0; 4]).is_err());
    }
}
