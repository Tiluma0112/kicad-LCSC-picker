//! Small, allocation-conscious S-expression reader for KiCad library files.

#[derive(Debug, Clone, PartialEq)]
pub enum SExpr {
    Atom(String),
    List(Vec<SExpr>),
}

impl SExpr {
    pub fn head(&self) -> Option<&str> {
        match self {
            Self::List(items) => items.first().and_then(SExpr::atom),
            Self::Atom(_) => None,
        }
    }

    pub fn atom(&self) -> Option<&str> {
        match self {
            Self::Atom(value) => Some(value.as_str()),
            Self::List(_) => None,
        }
    }

    pub fn as_list(&self) -> Option<&[SExpr]> {
        match self {
            Self::List(items) => Some(items),
            Self::Atom(_) => None,
        }
    }

    pub fn child(&self, head: &str) -> Option<&[SExpr]> {
        let items = self.as_list()?;
        if items.first().and_then(SExpr::atom) == Some(head) {
            return Some(items);
        }
        items.iter().find_map(|item| {
            if item.head() == Some(head) {
                item.as_list()
            } else {
                None
            }
        })
    }

    pub fn children<'a>(&'a self, head: &'a str) -> impl Iterator<Item = &'a [SExpr]> + 'a {
        self.as_list()
            .into_iter()
            .flatten()
            .filter(move |item| item.head() == Some(head))
            .filter_map(SExpr::as_list)
    }
}

pub fn parse(input: &str) -> Result<SExpr, String> {
    let bytes = input.as_bytes();
    let mut stack: Vec<Vec<SExpr>> = vec![Vec::new()];
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => index += 1,
            b'(' => {
                stack.push(Vec::new());
                index += 1;
            }
            b')' => {
                if stack.len() <= 1 {
                    return Err(format!("unexpected ')' at byte {index}"));
                }
                let completed = stack.pop().unwrap_or_default();
                if let Some(parent) = stack.last_mut() {
                    parent.push(SExpr::List(completed));
                }
                index += 1;
            }
            b'"' => {
                index += 1;
                let mut text = String::new();
                let mut closed = false;
                while index < bytes.len() {
                    let current = bytes[index];
                    if current == b'"' {
                        closed = true;
                        index += 1;
                        break;
                    }
                    if current == b'\\' {
                        index += 1;
                        if index >= bytes.len() {
                            break;
                        }
                        let escaped = bytes[index];
                        match escaped {
                            b'n' => text.push('\n'),
                            b'r' => text.push('\r'),
                            b't' => text.push('\t'),
                            b'"' => text.push('"'),
                            b'\\' => text.push('\\'),
                            other => text.push(other as char),
                        }
                        index += 1;
                        continue;
                    }
                    // KiCad files are UTF-8; copying a single byte is safe
                    // because non-ASCII bytes are pushed directly into a
                    // String only through from_utf8 boundaries below.
                    let start = index;
                    while index < bytes.len() && bytes[index] != b'"' && bytes[index] != b'\\' {
                        index += 1;
                    }
                    let chunk = std::str::from_utf8(&bytes[start..index]).map_err(|error| {
                        format!("invalid UTF-8 string at byte {start}: {error}")
                    })?;
                    text.push_str(chunk);
                }
                if !closed {
                    return Err("unterminated string literal".to_owned());
                }
                stack
                    .last_mut()
                    .ok_or_else(|| "string outside expression".to_owned())?
                    .push(SExpr::Atom(text));
            }
            _ => {
                let start = index;
                while index < bytes.len()
                    && !matches!(
                        bytes[index],
                        b' ' | b'\t' | b'\r' | b'\n' | b'(' | b')' | b'"'
                    )
                {
                    index += 1;
                }
                let atom = std::str::from_utf8(&bytes[start..index])
                    .map_err(|error| format!("invalid UTF-8 atom at byte {start}: {error}"))?;
                stack
                    .last_mut()
                    .ok_or_else(|| "atom outside expression".to_owned())?
                    .push(SExpr::Atom(atom.to_owned()));
            }
        }
    }
    if stack.len() != 1 {
        return Err("unclosed '(' expression".to_owned());
    }
    let mut root = stack.pop().unwrap_or_default();
    if root.len() != 1 {
        return Err(format!("expected one root expression, got {}", root.len()));
    }
    Ok(root.remove(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_quoted_values() {
        let value =
            parse("(footprint \"R0603\" (layer \"F.Cu\") (pad \"1\" smd rect (size 0.8 0.95)))")
                .unwrap();
        assert_eq!(value.head(), Some("footprint"));
        assert_eq!(value.as_list().unwrap()[1], SExpr::Atom("R0603".to_owned()));
        assert_eq!(value.child("layer").unwrap()[1].atom(), Some("F.Cu"));
        let pad = value.child("pad").unwrap();
        assert_eq!(pad[1].atom(), Some("1"));
    }

    #[test]
    fn handles_escapes_and_rejects_broken_input() {
        let value = parse("(descr \"a \\\"quote\\\" (paren)\")").unwrap();
        assert_eq!(
            value.child("descr").unwrap()[1].atom(),
            Some("a \"quote\" (paren)")
        );
        assert!(parse("(a (b)").is_err());
        assert!(parse("(a))").is_err());
        assert!(parse("\"unterminated").is_err());
    }
}
