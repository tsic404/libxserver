//! Minimal XML reader for the constrained xcb-proto schema. It keeps
//! structure and attributes, ignores text and documentation, and reports the
//! line of every element so generation failures can name their input.

#[derive(Debug, Clone)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
    pub text: String,
    pub line: usize,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|child| child.name == name)
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |child| child.name == name)
    }
}

#[derive(Debug, Clone)]
pub struct XmlError {
    pub line: usize,
    pub message: String,
}

impl XmlError {
    fn new(line: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            message: message.into(),
        }
    }
}

pub fn parse(src: &str) -> Result<Element, XmlError> {
    let mut parser = Parser {
        src: src.as_bytes(),
        pos: 0,
        line: 1,
    };
    parser.document()
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Parser<'a> {
    fn document(&mut self) -> Result<Element, XmlError> {
        self.skip_misc()?;
        if self.pos >= self.src.len() {
            return Err(XmlError::new(self.line, "empty document"));
        }
        let root = self.element()?;
        self.skip_misc()?;
        if self.pos != self.src.len() {
            return Err(XmlError::new(
                self.line,
                "trailing content after root element",
            ));
        }
        Ok(root)
    }

    fn starts(&self, prefix: &str) -> bool {
        self.src[self.pos..].starts_with(prefix.as_bytes())
    }

    fn eat(&mut self, count: usize) {
        let end = (self.pos + count).min(self.src.len());
        self.line += self.src[self.pos..end]
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        self.pos = end;
    }

    fn skip_whitespace(&mut self) {
        while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
            self.eat(1);
        }
    }

    fn skip_until(&mut self, terminator: &str) -> Result<(), XmlError> {
        if let Some(offset) = find(self.src, self.pos, terminator.as_bytes()) {
            self.eat(offset + terminator.len() - self.pos);
            Ok(())
        } else {
            Err(XmlError::new(
                self.line,
                format!("unterminated construct, expected {terminator}"),
            ))
        }
    }

    fn skip_misc(&mut self) -> Result<(), XmlError> {
        loop {
            self.skip_whitespace();
            if self.starts("<!--") {
                self.skip_until("-->")?;
            } else if self.starts("<?") {
                self.skip_until("?>")?;
            } else if self.starts("<!") {
                self.skip_until(">")?;
            } else {
                return Ok(());
            }
        }
    }

    fn skip_inner_misc(&mut self) -> Result<(), XmlError> {
        loop {
            self.skip_whitespace();
            if self.starts("<!--") {
                self.skip_until("-->")?;
            } else if self.starts("<![CDATA[") {
                self.skip_until("]]>")?;
            } else if self.starts("<?") {
                self.skip_until("?>")?;
            } else {
                return Ok(());
            }
        }
    }

    fn name(&mut self) -> Result<String, XmlError> {
        let start = self.pos;
        while self.pos < self.src.len() {
            let byte = self.src[self.pos];
            if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':') {
                self.eat(1);
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(XmlError::new(self.line, "expected a name"));
        }
        Ok(String::from_utf8_lossy(&self.src[start..self.pos]).into_owned())
    }

    fn quoted(&mut self) -> Result<String, XmlError> {
        if self.pos >= self.src.len() {
            return Err(XmlError::new(self.line, "expected a quoted value"));
        }
        let quote = self.src[self.pos];
        if quote != b'"' && quote != b'\'' {
            return Err(XmlError::new(self.line, "expected a quoted value"));
        }
        self.eat(1);
        let start = self.pos;
        while self.pos < self.src.len() && self.src[self.pos] != quote {
            self.eat(1);
        }
        if self.pos >= self.src.len() {
            return Err(XmlError::new(self.line, "unterminated attribute value"));
        }
        let raw = String::from_utf8_lossy(&self.src[start..self.pos]).into_owned();
        self.eat(1);
        Ok(decode_entities(&raw))
    }

    fn element(&mut self) -> Result<Element, XmlError> {
        if !self.starts("<") {
            return Err(XmlError::new(self.line, "expected an element"));
        }
        let line = self.line;
        self.eat(1);
        let name = self.name()?;
        let mut attrs = Vec::new();
        loop {
            self.skip_whitespace();
            if self.starts("/>") {
                self.eat(2);
                return Ok(Element {
                    name,
                    attrs,
                    children: Vec::new(),
                    text: String::new(),
                    line,
                });
            }
            if self.starts(">") {
                self.eat(1);
                break;
            }
            let key = self.name()?;
            self.skip_whitespace();
            if !self.starts("=") {
                return Err(XmlError::new(
                    self.line,
                    format!("attribute {key} has no value"),
                ));
            }
            self.eat(1);
            self.skip_whitespace();
            let value = self.quoted()?;
            attrs.push((key, value));
        }
        let mut children = Vec::new();
        let mut text = String::new();
        loop {
            self.skip_inner_misc()?;
            if self.pos >= self.src.len() {
                return Err(XmlError::new(
                    line,
                    format!("unterminated element <{name}>"),
                ));
            }
            if self.src[self.pos] != b'<' {
                let start = self.pos;
                while self.pos < self.src.len() && self.src[self.pos] != b'<' {
                    self.eat(1);
                }
                text.push_str(&String::from_utf8_lossy(&self.src[start..self.pos]));
                continue;
            }
            if self.starts("</") {
                self.eat(2);
                let closing = self.name()?;
                self.skip_whitespace();
                if !self.starts(">") {
                    return Err(XmlError::new(self.line, "expected > after closing tag"));
                }
                self.eat(1);
                if closing != name {
                    return Err(XmlError::new(
                        line,
                        format!("closing element </{closing}> does not match <{name}>"),
                    ));
                }
                return Ok(Element {
                    name,
                    attrs,
                    children,
                    text: text.trim().to_owned(),
                    line,
                });
            }
            children.push(self.element()?);
        }
    }
}

fn find(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|offset| from + offset)
}

fn decode_entities(value: &str) -> String {
    if !value.contains('&') {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        rest = &rest[index..];
        let Some(semicolon) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let entity = &rest[1..semicolon];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => None,
        };
        match decoded {
            Some(character) => {
                out.push(character);
                rest = &rest[semicolon + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}
