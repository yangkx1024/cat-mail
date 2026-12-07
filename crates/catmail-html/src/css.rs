//! Sanitizes message stylesheets and inline `style` attributes to block remote fetches
//! and prevent escaping the `<style>` element.
//!
//! CSS is re-serialized from `cssparser` tokens rather than copied as raw text, so CSS
//! escapes are decoded before filtering (`\75rl(` becomes `url(`). Unsupported or risky
//! constructs are dropped: at-rules other than `@media` and `@supports`, declarations
//! that fetch (`url()`, `image-set()`, …) or run script (`expression()`), `:has()`
//! selectors, and nested rules. All `<` characters are escaped as `\3c ` so `</style>`
//! or HTML comments cannot break out of `<style>`. Inline `style` attributes are
//! sanitized as declaration lists and escaped by ammonia as attribute values.
//!
//! When given a [`DarkPalette`], the same pass recolors color properties for dark mode.

use cssparser::{
    Delimiter, ParseError, Parser, ToCss as _, Token, TokenSerializationType, serialize_identifier,
};

use crate::dark::{self, Color, DarkPalette, Role};

/// Maximum retained stylesheet output in bytes to prevent pathological CSS bloat.
pub(super) const MAX_LEN: usize = 64 * 1024;
const MAX_RULES: usize = 2_000;
/// Maximum nesting depth for `@media` and `@supports` blocks.
const MAX_DEPTH: usize = 3;

/// CSS functions always dropped because they fetch external resources, sample other page
/// elements, or execute legacy IE script (`expression()`).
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

/// Sanitized message stylesheets and dark-mode metadata.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Stylesheet {
    pub(super) css: String,
    /// True if the stylesheet declares dark-mode styles via `prefers-color-scheme: dark`
    /// or `color-scheme: dark`.
    pub(super) adapts_to_dark: bool,
    /// True when recoloring is enabled and a color property uses a CSS variable
    /// (`var()`), which cannot be recolored statically.
    pub(super) colors_from_variables: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Style {
    pub(super) css: String,
    /// True when recoloring is enabled and a color property in this `style` attribute
    /// uses a CSS variable (`var()`), which cannot be recolored statically.
    pub(super) colors_from_variables: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Element {
    pub(super) media: Option<String>,
    pub(super) css: String,
}

/// Combines and sanitizes message `<style>` elements into one stylesheet, wrapping
/// `media`-attributed elements in `@media` blocks and optionally recoloring for dark
/// mode.
pub(super) fn sanitize(elements: &[Element], recolor: Option<DarkPalette>) -> Stylesheet {
    Sheet::new(MAX_LEN, recolor, None).all(elements)
}

/// Like [`sanitize`], but scopes every selector to `.scope` for embedding a message
/// inside another document. Maps leading `html`, `body`, and `:root` to `.scope` and
/// prefixes other selectors with `.scope `. `scope` must be a valid CSS identifier.
pub(super) fn sanitize_scoped(elements: &[Element], scope: &str) -> Stylesheet {
    Sheet::new(MAX_LEN, None, Some(scope)).all(elements)
}

/// Returns `true` for tokens that must never appear in output: URLs, [`REFUSED`]
/// functions, and at-keywords inside declarations.
fn is_refused(token: &Token<'_>) -> bool {
    match token {
        Token::Function(name) => REFUSED.iter().any(|f| name.eq_ignore_ascii_case(f)),
        Token::UnquotedUrl(_) | Token::BadUrl(_) | Token::AtKeyword(_) => true,
        _ => false,
    }
}

/// Sanitizes an inline `style` attribute as a declaration list, dropping disallowed
/// properties and optionally recoloring for dark mode.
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
    /// Remaining output byte budget.
    budget: usize,
    rules: usize,
    dark: bool,
    variables: bool,
    recolor: Option<DarkPalette>,
    /// True inside `@media (prefers-color-scheme: dark)` blocks. Lines stay uninverted
    /// while backgrounds and text still recolor, preserving true dark styles while
    /// fixing light cards whose text color was recolored outside the block.
    own_dark: bool,
    /// Class name scoping all selectors in [`sanitize_scoped`].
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

    /// Emits one `<style>` element's rules, wrapped in `@media` if `element.media` is
    /// non-empty. Invalid media queries cause the element to be ignored.
    fn element(&mut self, element: &Element) {
        let mut rules = Parser::new(&element.css);
        let Some(media) = element.media.as_deref().filter(|m| !m.trim().is_empty()) else {
            self.rules(&mut rules, 0);
            return;
        };
        let mut query = Parser::new(media);
        let mut prelude = Css::default();
        while let Ok(token) = query.next_including_whitespace().cloned() {
            // Reject `;` so a media attribute cannot terminate the `@media` rule.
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
                // Strip HTML comment delimiters left over from legacy stylesheet hiding.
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
            // EOF before `{` means this is not a valid style rule.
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
                // Semicolon-terminated at-rules (`@import`, `@charset`, `@namespace`) are
                // always dropped.
                Token::Semicolon => return,
                Token::CurlyBracketBlock => break,
                // Unentered `{}` blocks are skipped automatically by the next parser step.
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

    /// Emits an `@media` or `@supports` block containing its sanitized inner rules.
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

/// Re-serializes a selector list, optionally scoping each selector to a container class.
struct Selector<'s> {
    css: Css,
    scope: Option<&'s str>,
    /// Position within the current selector.
    lead: Lead,
}

#[derive(Clone, Copy, PartialEq)]
enum Lead {
    /// At the start of a selector, before any non-whitespace token.
    Start,
    /// Immediately after `html` or `:root` (rewritten as the scope), holding pending
    /// whitespace or `>` in case `body` follows.
    AfterRoot {
        space: bool,
        child: bool,
    },
    /// Inside the compound selector that replaced `html`/`body` (or whitespace after
    /// it); sibling combinators (`~`, `+`) here would escape the scope and are rejected.
    AfterScope {
        space: bool,
    },
    Rest,
}

fn is_sibling(token: &Token<'_>) -> bool {
    matches!(token, Token::Delim('~' | '+'))
}

impl Selector<'_> {
    /// Copies one token of the selector list, applying scoping if configured.
    fn copy<'i>(&mut self, parser: &mut Parser<'i>, token: &Token<'i>) -> Result<(), ()> {
        if self.scope.is_none() {
            return copy(parser, token, &mut self.css, Context::Selector);
        }
        // Commas inside function arguments (like `:is(a, b)`) are handled inside `copy`;
        // top-level commas start a new selector.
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
            // Reject leading sibling combinators that would target elements outside the
            // scope.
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

/// Consumes `root` after `:` if present, returning `true` for `:root`.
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
    /// True if any recolored property value used `var()`.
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
            // Skip invalid or dropped declarations up to the next `;`.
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
                    // Empty custom properties differ from unset properties because `var()`
                    // still resolves them instead of falling back; emit a space so
                    // engines keep a token.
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

/// Token-by-token CSS serializer that inserts `/**/` between adjacent tokens that would
/// otherwise merge (such as `u` and `rl(` or `1px` and `2px`).
#[derive(Default)]
struct Css {
    text: String,
    last: TokenSerializationType,
    /// Active dark-mode palette and property role for recoloring values.
    recolor: Option<(DarkPalette, Role)>,
    /// See [`Sheet::own_dark`].
    own_dark: bool,
    /// True if recoloring saw a `var()` call.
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

/// Copies `token` (and any nested block) to `out`, rejecting disallowed functions, nested
/// rules, and malformed tokens.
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

/// Copies remaining tokens in `parser` to `out`, recoloring color values when configured.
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

/// Parses one CSS color token or function (hex, name, `rgb()`, `hsl()`, `oklch()`, etc.),
/// decoding escapes before passing to `dark::parse`.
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
        // Sibling combinators inside the scoped container belong to the message itself.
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
        // `html > body` also collapses to the scope.
        assert_eq!(
            scoped("html > body p{x:1}html>body{y:2}html > p{z:3}"),
            ".q p{x:1;}.q{y:2;}.q > p{z:3;}"
        );
        // Commas inside functions do not split selectors; `body` inside descendants stays
        // `body`.
        assert_eq!(
            scoped(":is(p, li) a{x:1}div body{y:2}"),
            ".q :is(p, li) a{x:1;}.q div body{y:2;}"
        );
        // `html.dark` maps to the scope with `.dark`, which the container lacks.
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
        // Without `/**/`, `u` and `rl(` would merge into `url(`, bypassing the filter.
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
        // An unclosed rule ends at its `<style>` element boundary without bleeding into
        // the next element.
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
        // Malformed media queries drop the entire stylesheet.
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
        // Long rules hit the byte budget; short rules hit the rule-count limit.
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
        // Dark-mode rules keep their light text and dark backgrounds unchanged.
        assert_eq!(
            recolored(
                ".a{color:#000}@media (prefers-color-scheme: dark){.a{color:#eee;background:#111}}"
            ),
            ".a{color:#e0e0e0;}@media (prefers-color-scheme: dark){.a{color:#eeeeee;background:#111111;}}"
        );
        // Light backgrounds inside dark rules darken because their text may come from
        // outside rules and get recolored; lines stay uninverted.
        assert_eq!(
            recolored(
                "@media (prefers-color-scheme: dark){.card{background:white;border:1px solid #444}}"
            ),
            "@media (prefers-color-scheme: dark){.card{background:#202020;border:1px solid #444;}}"
        );
        // Nested conditional blocks work in either order.
        assert_eq!(
            recolored(
                "@media screen{@media (prefers-color-scheme: dark){.a{border-color:#444}}}\
                 @media (prefers-color-scheme: dark){@media (max-width:600px){.b{outline-color:#444}}}"
            ),
            "@media screen{@media (prefers-color-scheme: dark){.a{border-color:#444;}}}\
             @media (prefers-color-scheme: dark){@media (max-width:600px){.b{outline-color:#444;}}}"
        );
        // Custom properties inside dark rules still flag `colors_from_variables`.
        assert!(
            recolored_sheet(
                ":root{--bg:white}@media (prefers-color-scheme: dark){.a{background:var(--bg)}}"
            )
            .colors_from_variables
        );
        // Light-mode rules are recolored normally.
        assert_eq!(
            recolored("@media (prefers-color-scheme: light){.a{border-color:#000}}"),
            "@media (prefers-color-scheme: light){.a{border-color:#e0e0e0;}}"
        );
    }

    #[test]
    fn moves_colors_for_a_dark_page() {
        // White maps to the page background and black text maps to the reader foreground
        // across all notations.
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
        // Recoloring applies inside gradients and conditional blocks while leaving
        // surrounding tokens intact.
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
        // Custom properties not used for colors or never referenced do not flag
        // `colors_from_variables`.
        for plain in [".a{width:var(--w);--c:#fff}", ".a{color:#000}"] {
            assert!(!recolored_sheet(plain).colors_from_variables, "{plain}");
        }
        assert!(
            !sheet(".a{color:var(--fg)}").colors_from_variables,
            "not recolored"
        );
        assert!(sanitize_style("color:var(--fg)", Some(PALETTE)).colors_from_variables);
        // Custom property declarations are not recolored directly; values recolor at use
        // sites.
        assert_eq!(recolored(".a{--c:#000}"), ".a{--c:#000;}");
    }

    #[test]
    fn keeps_empty_custom_properties() {
        // Dropping an empty `--gap` declaration would trigger the `var()` fallback
        // instead.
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
