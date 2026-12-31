//! Cursor over the bytes of one response, with the lexical pieces of RFC 3501 §9: numbers,
//! atoms, quoted strings, literals and parenthesized lists.
//!
//! Nothing here indexes without a bounds check or recurses: the input comes from the server.

use std::borrow::Cow;
use std::str::FromStr;

/// The response doesn't follow the syntax at the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Malformed;

pub(super) type Parsed<T> = Result<T, Malformed>;

#[derive(Debug, Clone, Copy)]
pub(super) struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(input: &'a [u8]) -> Self {
        Self { rest: input }
    }

    pub fn peek(&self) -> Option<u8> {
        self.rest.first().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    /// Takes everything that is left.
    pub fn remainder(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.rest)
    }

    fn advance(&mut self, n: usize) -> Parsed<&'a [u8]> {
        let (taken, rest) = self.rest.split_at_checked(n).ok_or(Malformed)?;
        self.rest = rest;
        Ok(taken)
    }

    pub fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        if found {
            self.rest = &self.rest[1..];
        }
        found
    }

    pub fn expect(&mut self, byte: u8) -> Parsed<()> {
        self.eat(byte).then_some(()).ok_or(Malformed)
    }

    /// Takes `word` whatever its case.
    pub fn eat_word(&mut self, word: &str) -> bool {
        let found = self
            .rest
            .get(..word.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(word.as_bytes()));
        if found {
            self.rest = &self.rest[word.len()..];
        }
        found
    }

    pub fn take_while(&mut self, keep: impl Fn(u8) -> bool) -> &'a [u8] {
        let end = self
            .rest
            .iter()
            .position(|&byte| !keep(byte))
            .unwrap_or(self.rest.len());
        let (taken, rest) = self.rest.split_at(end);
        self.rest = rest;
        taken
    }

    /// Skips any spaces. The syntax has exactly one wherever it has any, but servers add more
    /// (DavMail before a literal, Surgemail before a closing parenthesis).
    pub fn spaces(&mut self) {
        self.take_while(|byte| byte == b' ');
    }

    /// Skips the spaces between two items: at least one.
    pub fn space(&mut self) -> Parsed<()> {
        self.expect(b' ')?;
        self.spaces();
        Ok(())
    }

    /// Whether an item ends here: at a space, a closing parenthesis or the end of the input.
    pub fn at_boundary(&self) -> bool {
        matches!(self.peek(), None | Some(b' ' | b')'))
    }

    pub fn number<T: FromStr>(&mut self) -> Parsed<T> {
        let digits = self.take_while(|byte| byte.is_ascii_digit());
        std::str::from_utf8(digits)
            .ok()
            .and_then(|digits| digits.parse().ok())
            .ok_or(Malformed)
    }

    /// Takes a bare word: everything up to a space, a parenthesis, a quote or the end of the
    /// line. Wider than the syntax's atom, which servers overstep (`]` and `\*` in flags,
    /// `%` in mailbox names).
    pub fn word(&mut self) -> Parsed<&'a [u8]> {
        let word =
            self.take_while(|byte| !matches!(byte, b' ' | b'(' | b')' | b'"' | b'\r' | b'\n'));
        if word.is_empty() {
            return Err(Malformed);
        }
        Ok(word)
    }

    /// Whether a quoted string or a literal starts here.
    pub fn at_string(&self) -> bool {
        matches!(self.rest, [b'"' | b'{', ..] | [b'~', b'{', ..])
    }

    /// Takes a quoted string or a literal.
    pub fn string(&mut self) -> Parsed<Cow<'a, [u8]>> {
        match self.peek() {
            Some(b'"') => self.quoted(),
            Some(b'{' | b'~') => self.literal().map(Cow::Borrowed),
            _ => Err(Malformed),
        }
    }

    /// Takes a string or `NIL`.
    pub fn nstring(&mut self) -> Parsed<Option<Cow<'a, [u8]>>> {
        if self.nil() {
            return Ok(None);
        }
        self.string().map(Some)
    }

    /// Runs `parse` and moves on only if it succeeds: after a failure the cursor is where
    /// it was.
    pub fn attempt<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        let mut ahead = *self;
        let parsed = parse(&mut ahead)?;
        *self = ahead;
        Ok(parsed)
    }

    /// Takes a string or a bare word. A brace that announces no literal starts a word.
    pub fn astring(&mut self) -> Parsed<Cow<'a, [u8]>> {
        match self.attempt(Self::string) {
            Err(Malformed) if self.peek() != Some(b'"') => self.word().map(Cow::Borrowed),
            string => string,
        }
    }

    /// Takes `NIL` if it stands by itself (`NILS` is a word).
    pub fn nil(&mut self) -> bool {
        self.attempt(|r| {
            (r.eat_word("NIL") && r.at_boundary())
                .then_some(())
                .ok_or(Malformed)
        })
        .is_ok()
    }

    fn quoted(&mut self) -> Parsed<Cow<'a, [u8]>> {
        self.expect(b'"')?;
        let plain =
            |r: &mut Self| r.take_while(|byte| !matches!(byte, b'"' | b'\\' | b'\r' | b'\n'));
        let start = plain(self);
        if self.eat(b'"') {
            return Ok(Cow::Borrowed(start));
        }
        let mut unescaped = start.to_vec();
        loop {
            match self.advance(1)?[0] {
                b'"' => return Ok(Cow::Owned(unescaped)),
                b'\\' => match self.advance(1)?[0] {
                    escaped @ (b'"' | b'\\') => unescaped.push(escaped),
                    b'\r' | b'\n' => return Err(Malformed),
                    // Only those two may be escaped; a server that escapes nothing sends a
                    // lone backslash, which is kept as it came.
                    other => unescaped.extend([b'\\', other]),
                },
                _ => return Err(Malformed),
            }
            unescaped.extend_from_slice(plain(self));
        }
    }

    /// Takes `{n}`, `{n+}` or `~{n}`, the line break after it and the `n` bytes it announces.
    fn literal(&mut self) -> Parsed<&'a [u8]> {
        self.eat(b'~');
        self.expect(b'{')?;
        let length: usize = self.number()?;
        self.eat(b'+');
        self.expect(b'}')?;
        self.expect(b'\r')?;
        self.expect(b'\n')?;
        self.advance(length)
    }

    /// Takes a parenthesized list of items separated by spaces; the list may be empty.
    pub fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Parsed<T>) -> Parsed<Vec<T>> {
        self.expect(b'(')?;
        let mut items = Vec::new();
        loop {
            self.spaces();
            if self.eat(b')') {
                return Ok(items);
            }
            items.push(item(self)?);
            if !self.at_boundary() {
                return Err(Malformed);
            }
        }
    }

    /// Skips one value of any kind: a string, a bare word or a parenthesized list with
    /// whatever it nests.
    pub fn skip_value(&mut self) -> Parsed<()> {
        match self.peek() {
            Some(b'(') => self.skip_list(),
            _ => self.astring().map(drop),
        }
    }

    /// Takes what square brackets hold, up to the closing one: a response code, or the
    /// section of a `BODY[…]` item. A bracket inside parentheses isn't the one: a flag in
    /// `PERMANENTFLAGS` may hold it (`OIB-Seen-[Gmail]/All` was seen), and so may a header
    /// field's name, which can also come as a literal.
    pub fn bracketed(&mut self) -> &'a [u8] {
        let start = self.rest;
        loop {
            self.take_while(|byte| !matches!(byte, b']' | b'('));
            if self.peek() != Some(b'(') {
                break;
            }
            if self.attempt(Self::skip_list).is_err() {
                // Parentheses that don't close: the first bracket it is. Looking once keeps
                // a line of nothing but `(` from being read over and over.
                self.take_while(|byte| byte != b']');
                break;
            }
        }
        &start[..start.len() - self.rest.len()]
    }

    /// Skips a parenthesized list and everything nested in it. Counts the depth instead of
    /// recursing, so nesting costs no stack.
    fn skip_list(&mut self) -> Parsed<()> {
        self.expect(b'(')?;
        let mut depth = 1usize;
        while depth > 0 {
            self.spaces();
            if self.eat(b'(') {
                depth += 1;
            } else if self.eat(b')') {
                depth -= 1;
            } else {
                self.astring()?;
            }
        }
        Ok(())
    }
}
