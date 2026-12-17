//! Single-line text editing model for the address field.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextField {
    text: String,
    /// Caret as a byte offset on a char boundary.
    caret: usize,
    all_selected: bool,
}

impl TextField {
    /// Replaces the content and selects all of it (what clicking the field does).
    pub fn set(&mut self, text: &str) {
        self.text = text.to_owned();
        self.caret = self.text.len();
        self.all_selected = true;
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    pub fn is_all_selected(&self) -> bool {
        self.all_selected && !self.text.is_empty()
    }

    fn take_selection(&mut self) -> bool {
        if self.is_all_selected() {
            self.text.clear();
            self.caret = 0;
            self.all_selected = false;
            return true;
        }
        self.all_selected = false;
        false
    }

    pub fn insert(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        self.take_selection();
        self.text.insert_str(self.caret, &s);
        self.caret += s.len();
    }

    fn prev(&self) -> usize {
        self.text[..self.caret]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.text[self.caret..]
            .chars()
            .next()
            .map_or(self.caret, |c| self.caret + c.len_utf8())
    }

    pub fn backspace(&mut self) {
        if self.take_selection() || self.caret == 0 {
            return;
        }
        let p = self.prev();
        self.text.replace_range(p..self.caret, "");
        self.caret = p;
    }

    pub fn delete(&mut self) {
        if self.take_selection() {
            return;
        }
        let n = self.next();
        self.text.replace_range(self.caret..n, "");
    }

    pub fn left(&mut self) {
        if std::mem::take(&mut self.all_selected) {
            self.caret = 0;
        } else {
            self.caret = self.prev();
        }
    }

    pub fn right(&mut self) {
        if std::mem::take(&mut self.all_selected) {
            self.caret = self.text.len();
        } else {
            self.caret = self.next();
        }
    }

    pub fn home(&mut self) {
        self.all_selected = false;
        self.caret = 0;
    }

    pub fn end(&mut self) {
        self.all_selected = false;
        self.caret = self.text.len();
    }

    pub fn select_all(&mut self) {
        self.all_selected = true;
        self.caret = self.text.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing() {
        let mut f = TextField::default();
        f.set("https://example.com/");
        f.insert("rüst");
        assert_eq!(f.text(), "rüst", "typing replaces the selection");
        f.left();
        f.left();
        f.backspace();
        assert_eq!(f.text(), "rst");
        f.home();
        f.delete();
        assert_eq!(f.text(), "st");
        f.end();
        f.insert(" lang\n");
        assert_eq!(f.text(), "st lang");
        f.select_all();
        f.backspace();
        assert_eq!(f.text(), "");
    }
}
