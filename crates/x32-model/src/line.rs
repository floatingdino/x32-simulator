//! `.scn` / `/node` line tokenizer (allocation-free).
//!
//! A line is `<path> <value> <value> ...`. Values are separated by whitespace (formatted values
//! carry their own padding, so double spaces appear); strings are double-quoted and may contain
//! spaces.

/// Iterator over the whitespace-separated tokens of a line; a `"..."` token (quotes included)
/// may contain spaces. An unterminated quote runs to the end of the line.
#[derive(Clone, Debug)]
pub struct Tokens<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> Tokens<'a> {
    pub fn new(line: &'a str) -> Self {
        Tokens { s: line, i: 0 }
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let b = self.s.as_bytes();
        while self.i < b.len() && b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
        if self.i >= b.len() {
            return None;
        }
        let start = self.i;
        if b[start] == b'"' {
            let end = b[start + 1..]
                .iter()
                .position(|&c| c == b'"')
                .map_or(b.len(), |p| start + 1 + p + 1);
            self.i = end;
        } else {
            while self.i < b.len() && !b[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
        }
        Some(&self.s[start..self.i])
    }
}

/// The text inside a `"..."` token (the token itself if it is not quoted).
pub fn unquote(tok: &str) -> &str {
    let t = tok.strip_prefix('"').unwrap_or(tok);
    t.strip_suffix('"').unwrap_or(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        let t: Vec<_> = Tokens::new("/ch/01/gate ON EXP2 -53.5 60.0 1  502  983 0").collect();
        assert_eq!(t.len(), 9);
        assert_eq!(t[6], "502");
        let t: Vec<_> = Tokens::new(r#"/ch/01/config "Kick In" 1 RD 0"#).collect();
        assert_eq!(t, ["/ch/01/config", "\"Kick In\"", "1", "RD", "0"]);
        assert_eq!(unquote(t[1]), "Kick In");
        let t: Vec<_> = Tokens::new(r#"/x "" "open"#).collect();
        assert_eq!(t, ["/x", "\"\"", "\"open"]);
        assert_eq!(unquote("\"open"), "open");
        assert_eq!(Tokens::new("   ").count(), 0);
    }
}
