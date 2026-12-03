//! Style sheets and `style` attributes from a message, rewritten so that they can't fetch
//! anything or end the `<style>` element they are put back in.
//!
//! Rules are written again from cssparser's tokens, never copied as text, so escapes are
//! already decoded when they are judged (`\75rl(` is `url(`). What isn't understood is
//! dropped: at-rules other than `@media` and `@supports`, declarations whose value
//! fetches (`url()`, `image-set()`, …) or is script (`expression()`), selectors with
//! `:has()` (matched again on every change, costly for a page built to be costly),
//! nested rules. The output has no `<` (written `\3c `), so neither `</style>` nor an
//! HTML comment can appear in it, however the HTML around it is parsed again: the sheet
//! can't change the document's structure.
//! A `style` attribute is rewritten as a rule's declarations; ammonia escapes it as an
//! attribute value.
//!
//! The same rewriting moves a message's colors for a dark page ([`dark`]),
//! given a palette: colors in the values of properties that take them.

use cssparser::{
    Delimiter, ParseError, Parser, ToCss as _, Token, TokenSerializationType, serialize_identifier,
};

use crate::dark::{self, Color, DarkPalette, Role};

/// The most of a message's style sheets that is kept, in bytes of output: email sheets
/// are a few kilobytes, a sheet much larger is built to be slow.
pub(super) const MAX_LEN: usize = 64 * 1024;
const MAX_RULES: usize = 2_000;
/// How deep `@media` and `@supports` may nest.
const MAX_DEPTH: usize = 3;

/// Functions refused anywhere: those that fetch something or show other content of the
/// page as an image, and IE's `expression()`, script that no engine runs any more.
const REFUSED: &[&str] = &[
    "url",
    "src",
    "image",
    "image-set",
    "-webkit-image-set",
    "cross-fade",
    "-webkit-cross-fade",
    "element",
    "-moz-element",
    "paint",
    "expression",
];

/// A message's style sheets as kept, and what they say about showing it on a dark page.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Stylesheet {
    pub(super) css: String,
    /// It has styles of its own for a dark appearance: `prefers-color-scheme: dark`, or
    /// `color-scheme` naming `dark`.
    pub(super) adapts_to_dark: bool,
    /// When recolored: it sets colors with custom properties (`var()`), which can't be.
    pub(super) colors_from_variables: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Style {
    pub(super) css: String,
    /// When recolored: it sets colors with custom properties (`var()`), which can't be.
    pub(super) colors_from_variables: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Element {
    pub(super) media: Option<String>,
    pub(super) css: String,
}

/// A message's style sheets, kept as one: each one parsed on its own (a rule left open
/// ends with its sheet), the rules of one for some media only inside an `@media` block.
/// With a palette, their colors are moved for a dark page.
pub(super) fn sanitize(elements: &[Element], recolor: Option<DarkPalette>) -> Stylesheet {
    Sheet::new(MAX_LEN, recolor, None).all(elements)
}

/// [`sanitize`], each rule made to apply only within the element of class `scope`, as the
/// message's sheet once the message is put inside another document: `html`, `body` and
/// `:root` at the start of a selector are that element, and any other selector matches
/// only inside it. `scope` must be an identifier.
pub(super) fn sanitize_scoped(elements: &[Element], scope: &str) -> Stylesheet {
    Sheet::new(MAX_LEN, None, Some(scope)).all(elements)
}

/// A token that is never written back: a URL, a [refused](REFUSED) function, or an at-rule
/// (`@import` has no place in a declaration).
fn is_refused(token: &Token<'_>) -> bool {
    match token {
        Token::Function(name) => REFUSED.iter().any(|f| name.eq_ignore_ascii_case(f)),
        Token::UnquotedUrl(_) | Token::BadUrl(_) | Token::AtKeyword(_) => true,
        _ => false,
    }
}

/// A `style` attribute written again from its declarations, as those of a rule: what
/// fetches is dropped, the rest kept. With a palette, its colors are moved for a dark
/// page.
pub(super) fn sanitize_style(style: &str, recolor: Option<DarkPalette>) -> Style {
    let mut declarations = Declarations::new(recolor, false);
    declarations.parse(&mut Parser::new(style));
    Style {
        css: declarations.out,
        colors_from_variables: declarations.variables,
    }
}

struct Sheet<'s> {
    out: String,
    /// Bytes `out` may still take.
    budget: usize,
    rules: usize,
    dark: bool,
    variables: bool,
    recolor: Option<DarkPalette>,
    /// Inside the message's own dark styles (`prefers-color-scheme: dark`), written for a
    /// dark page: lines aren't inverted. Backgrounds and text move as anywhere, which
    /// leaves those written for a dark page as they are (backgrounds only get darker and
    /// text only lighter) and fixes those that aren't, such as a white card whose text
    /// is set outside these styles and so moved.
    own_dark: bool,
    /// The class of the element the rules are scoped to ([`sanitize_scoped`]).
    scope: Option<&'s str>,
}

impl<'s> Sheet<'s> {
    fn new(budget: usize, recolor: Option<DarkPalette>, scope: Option<&'s str>) -> Self {
        Self {
            out: String::new(),
            budget,
            rules: 0,
            dark: false,
            variables: false,
            recolor,
            own_dark: false,
            scope,
        }
    }

    fn all(mut self, elements: &[Element]) -> Stylesheet {
        for element in elements {
            if self.full() {
                break;
            }
            self.element(element);
        }
        Stylesheet {
            css: self.out.replace('<', "\\3c "),
            adapts_to_dark: self.dark,
            colors_from_variables: self.variables,
        }
    }

    fn full(&self) -> bool {
        self.out.len() >= self.budget || self.rules >= MAX_RULES
    }

    /// A `<style>` element's rules, under its `media` attribute if it has one. One whose
    /// attribute isn't a media query list applies nowhere, as in a browser.
    fn element(&mut self, element: &Element) {
        let mut rules = Parser::new(&element.css);
        let Some(media) = element.media.as_deref().filter(|m| !m.trim().is_empty()) else {
            self.rules(&mut rules, 0);
            return;
        };
        let mut query = Parser::new(media);
        let mut prelude = Css::default();
        while let Ok(token) = query.next_including_whitespace().cloned() {
            // A `;` would end the at-rule it is put back in.
            if token == Token::Semicolon
                || copy(&mut query, &token, &mut prelude, Context::Prelude).is_err()
            {
                return;
            }
        }
        self.conditional("media", &prelude.text, 0, &mut rules);
    }

    fn rules(&mut self, parser: &mut Parser<'_>, depth: usize) {
        while !self.full() {
            let Ok(token) = parser.next().cloned() else {
                return;
            };
            match token {
                Token::AtKeyword(name) => self.at_rule(parser, &name, depth),
                // Left from hiding sheets from old browsers.
                Token::CDO | Token::CDC => {}
                token => self.style_rule(parser, &token),
            }
        }
    }

    fn style_rule<'i>(&mut self, parser: &mut Parser<'i>, first: &Token<'i>) {
        let mut selector = Selector {
            css: Css::default(),
            scope: self.scope,
            lead: Lead::Start,
        };
        let mut kept = selector.copy(parser, first).is_ok();
        loop {
            // Ended without a block: not a rule.
            let Ok(token) = parser.next_including_whitespace().cloned() else {
                return;
            };
            match token {
                Token::CurlyBracketBlock => break,
                token => kept = kept && selector.copy(parser, &token).is_ok(),
            }
        }
        let selector = selector.css;
        let mut declarations = Declarations::new(self.recolor, self.own_dark);
        let _ = parser.parse_nested_block(|block| {
            declarations.parse(block);
            Ok::<_, ParseError<()>>(())
        });
        let rule = format!("{}{{{}}}", selector.text.trim(), declarations.out);
        if !kept || declarations.out.is_empty() || self.out.len() + rule.len() > self.budget {
            return;
        }
        self.out.push_str(&rule);
        self.rules += 1;
        self.dark |= declarations.dark;
        self.variables |= declarations.variables;
    }

    fn at_rule(&mut self, parser: &mut Parser<'_>, name: &str, depth: usize) {
        let conditional =
            name.eq_ignore_ascii_case("media") || name.eq_ignore_ascii_case("supports");
        let mut kept = conditional && depth < MAX_DEPTH;
        let mut prelude = Css::default();
        loop {
            let Ok(token) = parser.next_including_whitespace().cloned() else {
                return;
            };
            match token {
                // `@import`, `@charset`, `@namespace`: never kept.
                Token::Semicolon => return,
                Token::CurlyBracketBlock => break,
                // A block not entered is skipped whole by the next call.
                token if kept => {
                    kept = copy(parser, &token, &mut prelude, Context::Prelude).is_ok()
                }
                _ => {}
            }
        }
        if !kept {
            return;
        }
        let name = name.to_ascii_lowercase();
        let _ = parser.parse_nested_block(|block| {
            self.conditional(&name, &prelude.text, depth, block);
            Ok::<_, ParseError<()>>(())
        });
    }

    /// `@name prelude { … }`, `@media` or `@supports`, with the rules in `block`.
    fn conditional(&mut self, name: &str, prelude: &str, depth: usize, block: &mut Parser<'_>) {
        let query = prelude.to_ascii_lowercase();
        let dark_query =
            name == "media" && query.contains("prefers-color-scheme") && query.contains("dark");
        let head = format!("@{name} {}{{", prelude.trim());
        let budget = self.budget.saturating_sub(self.out.len() + head.len() + 1);
        let mut inner = Sheet::new(budget, self.recolor, self.scope);
        inner.own_dark = self.own_dark || dark_query;
        inner.rules = self.rules;
        inner.rules(block, depth + 1);
        self.rules = inner.rules;
        self.dark |= inner.dark || dark_query;
        self.variables |= inner.variables;
        if !inner.out.is_empty() {
            self.out.push_str(&head);
            self.out.push_str(&inner.out);
            self.out.push('}');
        }
    }
}

/// A rule's selector list as it is written back, scoped if the sheet is.
struct Selector<'s> {
    css: Css,
    scope: Option<&'s str>,
    /// Where in the current selector of the list the next token is.
    lead: Lead,
}

#[derive(Clone, Copy, PartialEq)]
enum Lead {
    /// At its start, before anything but whitespace.
    Start,
    /// Right after `html` or `:root`, written as the scope, which a `body` below it (a
    /// descendant, `html body`, or a child, `html > body`) is too; with the whitespace and
    /// `>` between them held back.
    AfterRoot {
        space: bool,
        child: bool,
    },
    /// In the compound selector the scope was written in place of (`body.a:hover`), or
    /// in the whitespace after it: a sibling combinator here would reach outside the
    /// scope's element, so the rule is refused.
    AfterScope {
        space: bool,
    },
    Rest,
}

fn is_sibling(token: &Token<'_>) -> bool {
    matches!(token, Token::Delim('~' | '+'))
}

impl Selector<'_> {
    /// Writes a token of the selector list, as [`copy`] does.
    fn copy<'i>(&mut self, parser: &mut Parser<'i>, token: &Token<'i>) -> Result<(), ()> {
        if self.scope.is_none() {
            return copy(parser, token, &mut self.css, Context::Selector);
        }
        // Commas inside a function (`:is(a, b)`) are copied with it: this one is between
        // two selectors of the list.
        if *token == Token::Comma {
            self.lead = Lead::Start;
            return self.css.push(token);
        }
        let ident = |name: &str| matches!(token, Token::Ident(n) if n.eq_ignore_ascii_case(name));
        match self.lead {
            Lead::Start if matches!(token, Token::WhiteSpace(_)) => Ok(()),
            Lead::Start if ident("html") || (*token == Token::Colon && is_root(parser)) => {
                self.lead = Lead::AfterRoot {
                    space: false,
                    child: false,
                };
                self.push_scope()
            }
            Lead::Start if ident("body") => {
                self.lead = Lead::AfterScope { space: false };
                self.push_scope()
            }
            // Nothing a message's own page matches; of the scope's siblings once scoped.
            Lead::Start | Lead::AfterRoot { .. } | Lead::AfterScope { .. } if is_sibling(token) => {
                Err(())
            }
            Lead::Start => {
                self.lead = Lead::Rest;
                self.push_scope()?;
                self.css.push(&Token::WhiteSpace(" "))?;
                copy(parser, token, &mut self.css, Context::Selector)
            }
            Lead::AfterRoot { child, .. } if matches!(token, Token::WhiteSpace(_)) => {
                self.lead = Lead::AfterRoot { space: true, child };
                Ok(())
            }
            Lead::AfterRoot {
                space,
                child: false,
            } if *token == Token::Delim('>') => {
                self.lead = Lead::AfterRoot { space, child: true };
                Ok(())
            }
            Lead::AfterRoot { space, child } if (space || child) && ident("body") => {
                self.lead = Lead::AfterScope { space: false };
                Ok(())
            }
            Lead::AfterRoot { space, child } => {
                self.lead = if space || child {
                    Lead::Rest
                } else {
                    Lead::AfterScope { space: false }
                };
                if child {
                    self.css.push(&Token::WhiteSpace(" "))?;
                    self.css.push(&Token::Delim('>'))?;
                }
                if space || child {
                    self.css.push(&Token::WhiteSpace(" "))?;
                }
                copy(parser, token, &mut self.css, Context::Selector)
            }
            Lead::AfterScope { space } => {
                self.lead = match token {
                    Token::WhiteSpace(_) => Lead::AfterScope { space: true },
                    Token::Delim('>') => Lead::Rest,
                    _ if space => Lead::Rest,
                    _ => Lead::AfterScope { space: false },
                };
                copy(parser, token, &mut self.css, Context::Selector)
            }
            Lead::Rest => copy(parser, token, &mut self.css, Context::Selector),
        }
    }

    fn push_scope(&mut self) -> Result<(), ()> {
        let scope = self.scope.unwrap_or_default();
        self.css.push(&Token::Delim('.'))?;
        self.css.push(&Token::Ident(scope.into()))
    }
}

/// Whether the tokens after a `:` are `root`, which are then taken.
fn is_root(parser: &mut Parser<'_>) -> bool {
    parser
        .try_parse(|p| match p.next_including_whitespace() {
            Ok(Token::Ident(name)) if name.eq_ignore_ascii_case("root") => Ok(()),
            _ => Err(()),
        })
        .is_ok()
}

struct Declarations {
    out: String,
    dark: bool,
    /// A value whose colors are moved uses a custom property.
    variables: bool,
    recolor: Option<DarkPalette>,
    /// See [`Sheet::own_dark`].
    own_dark: bool,
}

impl Declarations {
    fn new(recolor: Option<DarkPalette>, own_dark: bool) -> Self {
        Self {
            out: String::new(),
            dark: false,
            variables: false,
            recolor,
            own_dark,
        }
    }

    fn parse(&mut self, parser: &mut Parser<'_>) {
        while !parser.is_exhausted() {
            // A declaration that isn't kept is skipped to the next `;`.
            let _ = parser.parse_until_after(Delimiter::Semicolon, |p| {
                let name = p.expect_ident()?.clone();
                p.expect_colon()?;
                let mut value = Css {
                    recolor: self.recolor.and_then(|p| Some((p, Role::of(&name)?))),
                    own_dark: self.own_dark,
                    ..Css::default()
                };
                copy_rest(p, &mut value, Context::Value).map_err(|()| ParseError::custom(()))?;
                self.variables |= value.variables;
                let mut value = value.text.trim();
                if value.is_empty() {
                    // A custom property may be empty, and that differs from unset: a
                    // `var()` of it takes no fallback. Written ` ` for engines that
                    // still want a token.
                    if !name.starts_with("--") {
                        return Err(ParseError::custom(()));
                    }
                    value = " ";
                }
                let _ = serialize_identifier(&name, &mut self.out);
                self.out.push(':');
                self.out.push_str(value);
                self.out.push(';');
                if name.eq_ignore_ascii_case("color-scheme")
                    && value.to_ascii_lowercase().contains("dark")
                {
                    self.dark = true;
                }
                Ok::<_, ParseError<()>>(())
            });
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Context {
    Selector,
    Prelude,
    Value,
}

/// CSS written back token by token. What separated two tokens may be gone (a comment),
/// and written next to each other they could read as one: `u/**/rl(` as `url(`, `1px/**/2px`
/// as one dimension. `/**/` keeps them apart where the grammar needs it.
#[derive(Default)]
struct Css {
    text: String,
    last: TokenSerializationType,
    /// Moves the colors written, as used in the value of the property being written.
    recolor: Option<(DarkPalette, Role)>,
    /// See [`Sheet::own_dark`].
    own_dark: bool,
    /// It recolors, and wrote a `var()`.
    variables: bool,
}

impl Css {
    fn push(&mut self, token: &Token<'_>) -> Result<(), ()> {
        let kind = token.serialization_type();
        if self.last.needs_separator_when_before(kind) {
            self.text.push_str("/**/");
        }
        self.last = kind;
        token.to_css(&mut self.text).map_err(|_| ())
    }

    fn color(&mut self, color: Color) -> Result<(), ()> {
        self.push(&Token::Hash(dark::hex(color).into()))
    }
}

/// Writes `token` (and the block it opens) to `out`, or refuses it: anything that
/// fetches, a nested rule, or what can't be written back faithfully.
fn copy<'i>(
    parser: &mut Parser<'i>,
    token: &Token<'i>,
    out: &mut Css,
    context: Context,
) -> Result<(), ()> {
    if is_refused(token) {
        return Err(());
    }
    let close = match token {
        Token::Function(name) => {
            if context == Context::Selector && name.eq_ignore_ascii_case("has") {
                return Err(());
            }
            out.variables |= out.recolor.is_some() && name.eq_ignore_ascii_case("var");
            Token::CloseParenthesis
        }
        Token::ParenthesisBlock => Token::CloseParenthesis,
        Token::SquareBracketBlock => Token::CloseSquareBracket,
        Token::CurlyBracketBlock
        | Token::BadString(_)
        | Token::CDO
        | Token::CDC
        | Token::CloseParenthesis
        | Token::CloseSquareBracket
        | Token::CloseCurlyBracket => return Err(()),
        token => return out.push(token),
    };
    out.push(token)?;
    parser
        .parse_nested_block(|block| {
            copy_rest(block, out, context).map_err(|()| ParseError::custom(()))
        })
        .map_err(|_: ParseError<()>| ())?;
    out.push(&close)
}

/// Writes the rest of `parser` to `out` as [`copy`] does, the colors moved if `out`
/// recolors.
fn copy_rest(parser: &mut Parser<'_>, out: &mut Css, context: Context) -> Result<(), ()> {
    loop {
        if let Some((palette, role)) = out.recolor
            && !(out.own_dark && role == Role::Line)
            && let Ok(color) = parser.try_parse(parse_color)
        {
            out.color(palette.recolor(color, role))?;
            continue;
        }
        let Ok(token) = parser.next_including_whitespace().cloned() else {
            return Ok(());
        };
        copy(parser, &token, out, context)?;
    }
}

/// A color as CSS writes it: a hex color, a name, or a color function (`rgb()`, `hsl()`,
/// `oklch()`, …) with its arguments. Read as its tokens are written back, escapes decoded
/// (`bl\61 ck` is `black`), as a browser reads it.
fn parse_color(parser: &mut Parser<'_>) -> Result<Color, ParseError<()>> {
    let token = parser.next_including_whitespace()?.clone();
    let mut decoded = Css::default();
    let colorish = matches!(
        token,
        Token::Hash(_) | Token::IDHash(_) | Token::Ident(_) | Token::Function(_)
    );
    if !colorish || copy(parser, &token, &mut decoded, Context::Value).is_err() {
        return Err(ParseError::custom(()));
    }
    dark::parse(&decoded.text).ok_or_else(|| ParseError::custom(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(source: &str) -> Stylesheet {
        sanitize(
            &[Element {
                media: None,
                css: source.into(),
            }],
            None,
        )
    }

    fn css(source: &str) -> String {
        sheet(source).css
    }

    #[test]
    fn keeps_rules_and_conditional_blocks() {
        assert_eq!(
            css(".a  p , td.b { color : red ; padding:4px 8px !important }"),
            ".a  p , td.b{color:red;padding:4px 8px !important;}"
        );
        assert_eq!(
            css(
                "@media screen and (max-width:600px){.a{width:100%}} @supports (display:grid){.b{display:grid}}"
            ),
            "@media screen and (max-width:600px){.a{width:100%;}}@supports (display:grid){.b{display:grid;}}"
        );
        assert_eq!(css("<!-- .a{color:red} -->"), ".a{color:red;}");
    }

    #[test]
    fn drops_what_fetches_and_keeps_the_rest_of_the_rule() {
        assert_eq!(
            css(".a{color:red;background:url(https://t.example/p.gif);margin:0}"),
            ".a{color:red;margin:0;}"
        );
        for fetching in [
            r#".a{background:url("https://t.example/p.gif")}"#,
            r".a{background:\75rl(https://t.example/p.gif)}",
            r".a{background:u\72 l(https://t.example/p.gif)}",
            r#".a{background-image:image-set("p.png" 1x)}"#,
            r#".a{background-image:-webkit-image-set("p.png" 1x)}"#,
            r#".a{background:cross-fade(url(a.png),url(b.png))}"#,
            r#".a{list-style:image("p.png")}"#,
            r#".a{cursor:url(c.cur),auto}"#,
            r#".a{background:element(#x)}"#,
            r#".a{--x:url(p.png)}"#,
            r#".a{background:URL(p.png)}"#,
        ] {
            assert_eq!(css(fetching), "", "{fetching}");
        }
        for at_rule in [
            "@import url(https://t.example/s.css);.a{color:red}",
            "@import 'https://t.example/s.css';.a{color:red}",
            "@font-face{font-family:x;src:url(https://t.example/f.woff)}.a{color:red}",
            "@\\69mport 'https://t.example/s.css';.a{color:red}",
            "@namespace svg url(http://www.w3.org/2000/svg);.a{color:red}",
        ] {
            assert_eq!(css(at_rule), ".a{color:red;}", "{at_rule}");
        }
    }

    #[test]
    fn drops_costly_selectors_and_nested_rules() {
        assert_eq!(
            css("div:has(> p){color:red}.b{color:blue}"),
            ".b{color:blue;}"
        );
        assert_eq!(css(".a{color:red;&:hover{color:blue}}"), ".a{color:red;}");
        assert_eq!(
            css("@media a{@media b{@media c{@media d{.x{color:red}}}}}"),
            "",
            "nested too deep"
        );
    }

    fn scoped(source: &str) -> String {
        let elements = [Element {
            media: None,
            css: source.into(),
        }];
        sanitize_scoped(&elements, "q").css
    }

    #[test]
    fn a_scoped_sheet_does_not_reach_its_elements_siblings() {
        for outside in [
            "body ~ div{display:none}",
            "body + div{display:none}",
            "body.a:hover ~ div{display:none}",
            "html ~ div{display:none}",
            "html.a + div{display:none}",
            "html > body ~ div{display:none}",
            ":root + div{display:none}",
            "~ div{display:none}",
            "+ div{display:none}",
        ] {
            assert_eq!(
                scoped(&format!("{outside}.b{{color:red}}")),
                ".q .b{color:red;}",
                "{outside}"
            );
        }
        // Siblings inside it are the message's own.
        assert_eq!(
            scoped("body .a ~ .b{color:red}body > .a + .b{color:red}h1 + p{color:red}"),
            ".q .a ~ .b{color:red;}.q > .a + .b{color:red;}.q h1 + p{color:red;}"
        );
    }

    #[test]
    fn a_scoped_sheet_applies_only_within_its_element() {
        assert_eq!(
            scoped("body{margin:0}html body .a{color:red} :root{color:blue}"),
            ".q{margin:0;}.q .a{color:red;}.q{color:blue;}"
        );
        assert_eq!(
            scoped("p, .a > b, html{x:1} * {y:2}"),
            ".q p,.q .a > b,.q{x:1;}.q *{y:2;}"
        );
        // `body` as the root's child is the scope as well.
        assert_eq!(
            scoped("html > body p{x:1}html>body{y:2}html > p{z:3}"),
            ".q p{x:1;}.q{y:2;}.q > p{z:3;}"
        );
        // Commas within a function separate nothing; `body` past the start is any body.
        assert_eq!(
            scoped(":is(p, li) a{x:1}div body{y:2}"),
            ".q :is(p, li) a{x:1;}.q div body{y:2;}"
        );
        // `html.dark` is the scope with that class, which it doesn't have.
        assert_eq!(
            scoped("@media (max-width:600px){html.dark p{x:1}}"),
            "@media (max-width:600px){.q.dark p{x:1;}}"
        );
    }

    #[test]
    fn output_has_no_markup() {
        let sheet = css(r#".a::after{content:"</style><img src=x onerror=alert(1)>"}"#);
        assert!(!sheet.contains('<'), "{sheet}");
        assert!(sheet.contains(r"\3c /style>"), "{sheet}");
    }

    #[test]
    fn rewriting_is_stable() {
        for source in [
            ".a p{color:red;margin:0 auto}@media (max-width:600px){.a{width:100%!important}}",
            r#".a::after{content:"<b>"}"#,
        ] {
            let once = css(source);
            assert_eq!(css(&once), once);
        }
    }

    #[test]
    fn keeps_tokens_apart_that_a_comment_separated() {
        // Joined, `u` and `rl(` would be `url(`: a fetch the filter never saw.
        assert_eq!(
            css(r#".a{background:u/**/rl("https://t.example/p.gif")}"#),
            r#".a{background:u/**/rl("https://t.example/p.gif");}"#
        );
        assert_eq!(css(".a{margin:1px/**/2px}"), ".a{margin:1px/**/2px;}");
        assert_eq!(css("div/**/p{color:red}"), "div/**/p{color:red;}");
        for source in [
            r#".a{background:u/**/rl("https://t.example/p.gif")}"#,
            ".a{width:calc(1px/**/+2px)}",
            "@media scr/**/een{.a{color:red}}",
        ] {
            let once = css(source);
            assert_eq!(css(&once), once, "{source}");
        }
    }

    #[test]
    fn a_sheet_for_some_media_applies_only_to_them() {
        let element = |media: &str, css: &str| Element {
            media: Some(media.into()),
            css: css.into(),
        };
        let sheets = sanitize(
            &[
                element("print", "p{display:none}"),
                element(" ", ".a{color:red}"),
                element("(prefers-color-scheme: dark)", ".b{color:#eee}"),
            ],
            None,
        );
        assert_eq!(
            sheets.css,
            "@media print{p{display:none;}}.a{color:red;}\
             @media (prefers-color-scheme: dark){.b{color:#eee;}}"
        );
        assert!(sheets.adapts_to_dark);
        // A rule left open ends with its sheet: it doesn't take in the next one.
        let sheets = sanitize(
            &[
                element("print", "p{display:none"),
                Element {
                    media: None,
                    css: ".a{color:red}".into(),
                },
            ],
            None,
        );
        assert_eq!(sheets.css, "@media print{p{display:none;}}.a{color:red;}");
        // Not a media query list: the sheet applies nowhere.
        for media in ["print;", "print{}.x", "@import x", "url(x)"] {
            assert_eq!(
                sanitize(&[element(media, "p{display:none}")], None).css,
                "",
                "{media}"
            );
        }
    }

    #[test]
    fn stops_at_the_size_limit() {
        // Long rules reach the size limit; short ones, the number of rules.
        let rule = format!(".a{{content:\"{}\";}}", "x".repeat(100));
        let kept = css(&rule.repeat(2 * MAX_LEN / rule.len()));
        assert!(
            kept.len() <= MAX_LEN && kept.len() > MAX_LEN - rule.len(),
            "{}",
            kept.len()
        );
        assert!(kept.ends_with('}'));
        let kept = css(&".a{color:red;}".repeat(2 * MAX_RULES));
        assert_eq!(kept.matches('{').count(), MAX_RULES);
    }

    #[test]
    fn finds_dark_styles() {
        assert!(!sheet(".a{color:#333}").adapts_to_dark);
        assert!(sheet("@media (prefers-color-scheme: dark){.a{color:#eee}}").adapts_to_dark);
        assert!(sheet(":root{color-scheme:light dark}").adapts_to_dark);
    }

    use crate::dark::TEST_PALETTE as PALETTE;

    fn recolored_sheet(source: &str) -> Stylesheet {
        let element = Element {
            media: None,
            css: source.into(),
        };
        sanitize(&[element], Some(PALETTE))
    }

    fn recolored(source: &str) -> String {
        recolored_sheet(source).css
    }

    fn recolored_style(style: &str) -> String {
        sanitize_style(style, Some(PALETTE)).css
    }

    #[test]
    fn moves_only_what_a_messages_own_dark_styles_get_wrong() {
        // Written for a dark page, their light text and dark backgrounds come out the same.
        assert_eq!(
            recolored(
                ".a{color:#000}@media (prefers-color-scheme: dark){.a{color:#eee;background:#111}}"
            ),
            ".a{color:#e0e0e0;}@media (prefers-color-scheme: dark){.a{color:#eeeeee;background:#111111;}}"
        );
        // A light background there is made dark: the text on it may be set outside them,
        // and moved. Their lines aren't inverted.
        assert_eq!(
            recolored(
                "@media (prefers-color-scheme: dark){.card{background:white;border:1px solid #444}}"
            ),
            "@media (prefers-color-scheme: dark){.card{background:#202020;border:1px solid #444;}}"
        );
        // Nested either way.
        assert_eq!(
            recolored(
                "@media screen{@media (prefers-color-scheme: dark){.a{border-color:#444}}}\
                 @media (prefers-color-scheme: dark){@media (max-width:600px){.b{outline-color:#444}}}"
            ),
            "@media screen{@media (prefers-color-scheme: dark){.a{border-color:#444;}}}\
             @media (prefers-color-scheme: dark){@media (max-width:600px){.b{outline-color:#444;}}}"
        );
        // Colors from variables there can't be moved, nor the rest around them.
        assert!(
            recolored_sheet(
                ":root{--bg:white}@media (prefers-color-scheme: dark){.a{background:var(--bg)}}"
            )
            .colors_from_variables
        );
        // Light styles are moved like any.
        assert_eq!(
            recolored("@media (prefers-color-scheme: light){.a{border-color:#000}}"),
            "@media (prefers-color-scheme: light){.a{border-color:#e0e0e0;}}"
        );
    }

    #[test]
    fn moves_colors_for_a_dark_page() {
        // White goes to the page and black text to the reader's text, in any notation.
        assert_eq!(
            recolored(".a{background:#fff;color:black;padding:4px}"),
            ".a{background:#202020;color:#e0e0e0;padding:4px;}"
        );
        for white in [
            "WHITE",
            "#ffffff",
            "rgb(255, 255, 255)",
            "rgb(100% 100% 100%)",
            "hsl(0, 0%, 100%)",
            "hsl(120deg 0% 100%)",
            "oklch(1 0 0)",
        ] {
            assert_eq!(
                recolored(&format!(".a{{background-color:{white}}}")),
                ".a{background-color:#202020;}",
                "{white}"
            );
        }
        assert_eq!(
            recolored(".a{color:rgba(0,0,0,.5)}.b{color:rgb(0 0 0 / 25%)}"),
            ".a{color:#e0e0e080;}.b{color:#e0e0e040;}"
        );
        // Inside a value, a gradient, a conditional block; what is around stays.
        assert_eq!(
            recolored(
                "@media (max-width:600px){.a{border:1px solid #000!important;\
                 background-image:linear-gradient(#fff,#000)}}"
            ),
            "@media (max-width:600px){.a{border:1px solid #e0e0e0!important;\
             background-image:linear-gradient(#202020,#000000);}}"
        );
    }

    #[test]
    fn leaves_what_is_no_color_alone() {
        for kept in [
            "#fff{margin:0;}",
            ".a{font-family:Tomato,sans-serif;}",
            ".a{color:currentColor;background:transparent;}",
            ".a{color:inherit;}",
            ".a{color:rgb(0,0,0,0,0);}",
            ".a{color:#12345;}",
            ".a{content:\"#000\";}",
        ] {
            assert_eq!(recolored(kept), kept);
        }
    }

    #[test]
    fn moves_escaped_colors() {
        assert_eq!(
            recolored_style(r"color:bl\61 ck;background:\72 gb(255,255,255)"),
            "color:#e0e0e0;background:#202020;"
        );
        assert_eq!(
            recolored(r".a{background:#\66 ff}"),
            ".a{background:#202020;}"
        );
    }

    #[test]
    fn finds_colors_set_with_custom_properties() {
        for uses in [
            ".a{--fg:white;color:var(--fg);background:#222}",
            ".a{border:1px solid var(--c, #000)}",
            "@media (max-width:600px){.a{background:VAR(--bg)}}",
        ] {
            assert!(recolored_sheet(uses).colors_from_variables, "{uses}");
        }
        // Not for a color, or not used: nothing to tell.
        for plain in [".a{width:var(--w);--c:#fff}", ".a{color:#000}"] {
            assert!(!recolored_sheet(plain).colors_from_variables, "{plain}");
        }
        assert!(
            !sheet(".a{color:var(--fg)}").colors_from_variables,
            "not recolored"
        );
        assert!(sanitize_style("color:var(--fg)", Some(PALETTE)).colors_from_variables);
        // A custom property's own value isn't moved: where it is used decides.
        assert_eq!(recolored(".a{--c:#000}"), ".a{--c:#000;}");
    }

    #[test]
    fn keeps_empty_custom_properties() {
        // Empty, `--gap` keeps `var()` from its fallback; dropped, it would apply it.
        let kept = ".a{--gap: ;padding:var(--gap,1000px);}";
        for source in [".a{--gap:;padding:var(--gap,1000px)}", kept] {
            assert_eq!(css(source), kept, "{source}");
        }
        assert_eq!(
            sanitize_style("--gap:;color:red", None).css,
            "--gap: ;color:red;"
        );
        assert_eq!(css(".a{color:;margin:0}"), ".a{margin:0;}");
    }

    #[test]
    fn moves_colors_in_a_style_attribute() {
        assert_eq!(
            recolored_style("color: #000; background-color :white;width:1px"),
            "color:#e0e0e0;background-color:#202020;width:1px;"
        );
    }
}
