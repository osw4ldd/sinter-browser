//! Font family resolution for page text: `@font-face` fonts loaded into
//! DirectWrite from memory, then installed fonts, then the generic family.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use sinter_render::FamilyId;
use sinter_render::WebFont;
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteFactory5, IDWriteFontCollection, IDWriteInMemoryFontFileLoader,
};
use windows::core::{BOOL, HSTRING, Interface};

/// A family to create text formats with.
#[derive(Clone)]
pub struct Resolved {
    /// Cache key for text formats (unique per font file and family).
    pub key: Arc<str>,
    pub name: HSTRING,
    /// Collection holding a web font; `None` = the system collection.
    pub collection: Option<IDWriteFontCollection>,
}

struct Loaded {
    collection: IDWriteFontCollection,
    family: HSTRING,
}

/// One `@font-face` rule of the page being shown.
struct Face {
    family: String,
    weight: (u16, u16),
    italic: bool,
    url: String,
}

/// Web fonts loaded so far plus the family mapping of the current page.
#[derive(Default)]
pub struct Registry {
    /// Font files by URL (`None` = DirectWrite rejected the data).
    files: RefCell<HashMap<String, Option<Loaded>>>,
    faces: RefCell<Vec<Face>>,
    resolved: RefCell<HashMap<(FamilyId, u16, bool), Option<Resolved>>>,
    installed: RefCell<HashMap<String, bool>>,
    loader: RefCell<Option<IDWriteInMemoryFontFileLoader>>,
}

/// Fonts kept in memory at most (oldest pages' fonts are not evicted; a
/// page cannot load more than this many).
const MAX_FILES: usize = 256;

impl Registry {
    /// Makes `fonts` (the shown page's loaded web fonts) the active mapping,
    /// loading new files into DirectWrite. Returns whether resolution changed.
    pub fn set_page_fonts(&self, factory: &IDWriteFactory, fonts: &[WebFont]) -> bool {
        let same = {
            let faces = self.faces.borrow();
            faces.len() == fonts.len()
                && faces
                    .iter()
                    .zip(fonts)
                    .all(|(a, b)| a.url == b.url && a.family == b.family)
        };
        if same {
            return false;
        }
        for f in fonts {
            let known = self.files.borrow().contains_key(&f.url);
            if !known && self.files.borrow().len() < MAX_FILES {
                let loaded = self.load(factory, &f.data);
                if loaded.is_none() {
                    eprintln!("[font] {}: not loadable", f.url);
                }
                self.files.borrow_mut().insert(f.url.clone(), loaded);
            }
        }
        *self.faces.borrow_mut() = fonts
            .iter()
            .map(|f| Face {
                family: f.family.clone(),
                weight: f.weight,
                italic: f.italic,
                url: f.url.clone(),
            })
            .collect();
        self.resolved.borrow_mut().clear();
        true
    }

    fn load(&self, factory: &IDWriteFactory, data: &[u8]) -> Option<Loaded> {
        let len = u32::try_from(data.len()).ok()?;
        // SAFETY: plain COM calls on live objects. With no owner object the
        // in-memory loader copies `data` before returning, so the slice only
        // has to live for the CreateInMemoryFontFileReference call.
        unsafe {
            let f5: IDWriteFactory5 = factory.cast().ok()?;
            let loader = {
                let mut cell = self.loader.borrow_mut();
                match cell.as_ref() {
                    Some(l) => l.clone(),
                    None => {
                        let l = f5.CreateInMemoryFontFileLoader().ok()?;
                        f5.RegisterFontFileLoader(&l).ok()?;
                        *cell = Some(l.clone());
                        l
                    }
                }
            };
            let file = loader
                .CreateInMemoryFontFileReference(factory, data.as_ptr().cast(), len, None)
                .ok()?;
            let builder = f5.CreateFontSetBuilder().ok()?;
            builder.AddFontFile(&file).ok()?;
            let set = builder.CreateFontSet().ok()?;
            let collection: IDWriteFontCollection =
                f5.CreateFontCollectionFromFontSet(&set).ok()?.cast().ok()?;
            if collection.GetFontFamilyCount() == 0 {
                return None;
            }
            let names = collection.GetFontFamily(0).ok()?.GetFamilyNames().ok()?;
            let n = names.GetStringLength(0).ok()? as usize;
            let mut buf = vec![0u16; n + 1];
            names.GetString(0, &mut buf).ok()?;
            buf.truncate(n);
            Some(Loaded {
                collection,
                family: HSTRING::from_wide(&buf),
            })
        }
    }

    /// The first available family of `id` for this weight and style, or
    /// `None` when only its generic family applies.
    pub fn resolve(
        &self,
        factory: &IDWriteFactory,
        id: FamilyId,
        weight: u16,
        italic: bool,
    ) -> Option<Resolved> {
        if let Some(r) = self.resolved.borrow().get(&(id, weight, italic)) {
            return r.clone();
        }
        let r = id.names().iter().find_map(|name| {
            self.web_face(name, weight, italic)
                .or_else(|| self.installed(factory, name))
        });
        self.resolved
            .borrow_mut()
            .insert((id, weight, italic), r.clone());
        r
    }

    /// Best `@font-face` match for `family` (CSS Fonts 4 §5.2, simplified:
    /// style first, then the closest weight).
    fn web_face(&self, family: &str, weight: u16, italic: bool) -> Option<Resolved> {
        let faces = self.faces.borrow();
        let files = self.files.borrow();
        let distance = |f: &Face| {
            let w = if weight < f.weight.0 {
                f.weight.0 - weight
            } else {
                weight.saturating_sub(f.weight.1)
            };
            (u32::from(f.italic != italic) << 16) + u32::from(w)
        };
        let face = faces
            .iter()
            .filter(|f| f.family == family && matches!(files.get(&f.url), Some(Some(_))))
            .min_by_key(|f| distance(f))?;
        let loaded = files.get(&face.url)?.as_ref()?;
        Some(Resolved {
            key: Arc::from(format!("{}#{}", face.url, loaded.family)),
            name: loaded.family.clone(),
            collection: Some(loaded.collection.clone()),
        })
    }

    fn installed(&self, factory: &IDWriteFactory, name: &str) -> Option<Resolved> {
        let known = self.installed.borrow().get(name).copied();
        let exists = known.unwrap_or_else(|| {
            let mut collection = None;
            let (mut index, mut exists) = (0u32, BOOL(0));
            // SAFETY: out-pointers are locals that live across the calls.
            let found = unsafe {
                factory
                    .GetSystemFontCollection(&mut collection, false)
                    .is_ok()
                    && collection.is_some_and(|c| {
                        c.FindFamilyName(&HSTRING::from(name), &mut index, &mut exists)
                            .is_ok()
                    })
            };
            let exists = found && exists.as_bool();
            self.installed.borrow_mut().insert(name.to_owned(), exists);
            exists
        });
        exists.then(|| Resolved {
            key: Arc::from(name),
            name: HSTRING::from(name),
            collection: None,
        })
    }
}
