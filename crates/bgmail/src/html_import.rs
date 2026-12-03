//! Mail HTML into the editor: what a draft, an unsent message or a signature made
//! elsewhere is written with, as far as the editor can hold it. What it can't (tables,
//! backgrounds, sizes inside a line) comes as text.

use std::cell::RefCell;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use ui::{
    link_ranges, Align, CharStyle, FontFamily, InlineImage, ListKind, ParaStyle, RichDocument,
    TextSize, IMAGE_CHAR, MAX_INDENT,
};

/// Longest HTML taken with its formatting; a longer one comes as text.
const MAX_IMPORT_BYTES: usize = 1024 * 1024;

/// The indent one level of the editor gives in a sent mail, in CSS pixels.
const INDENT_PX: f32 = 40.0;

/// `html` as a document of the editor. `image` finds the picture behind a `src` (`cid:`
/// or `data:`); one it doesn't know is left out.
pub fn rich_from_html(html: &str, image: impl Fn(&str) -> Option<InlineImage>) -> RichDocument {
    if html.len() > MAX_IMPORT_BYTES {
        return RichDocument::plain(&mail_core::html_to_text(html));
    }
    let tokenizer = Tokenizer::new(
        Sink(RefCell::new(Importer::new(&image))),
        TokenizerOpts::default(),
    );
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    // Only a script stops the tokenizer early, and it is never asked to run one.
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    tokenizer.sink.0.into_inner().finish()
}

struct Sink<'a>(RefCell<Importer<'a>>);

impl TokenSink for Sink<'_> {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut importer = self.0.borrow_mut();
        match token {
            Token::CharacterTokens(text) => importer.text(&text),
            Token::TagToken(tag) => match tag.kind {
                TagKind::StartTag => {
                    importer.open(&tag);
                    // What a tree builder would tell the tokenizer: these hold no tags.
                    match &*tag.name {
                        "script" => return TokenSinkResult::RawData(RawKind::ScriptData),
                        "style" => return TokenSinkResult::RawData(RawKind::Rawtext),
                        "title" | "textarea" => return TokenSinkResult::RawData(RawKind::Rcdata),
                        _ => {}
                    }
                }
                TagKind::EndTag => importer.close(&tag.name),
            },
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

/// An open element, with the styles to go back to when it closes.
struct Open {
    name: String,
    chars: CharStyle,
    para: ParaStyle,
    link: Option<usize>,
}

struct Importer<'a> {
    image: &'a dyn Fn(&str) -> Option<InlineImage>,
    text: String,
    runs: Vec<(usize, CharStyle)>,
    paras: Vec<ParaStyle>,
    images: Vec<InlineImage>,
    links: Vec<String>,
    stack: Vec<Open>,
    chars: CharStyle,
    para: ParaStyle,
    /// Where the line being written starts.
    line_start: usize,
    /// Style of the line being written, from its first text.
    line_para: Option<ParaStyle>,
    /// A `<br>` ended the line: it only shows if something follows in its block.
    broken: bool,
    /// A space to write before the next word, and how it is styled.
    space: Option<CharStyle>,
    /// Depth of elements whose text isn't shown.
    skipped: usize,
    preformatted: usize,
    list_depth: u8,
}

const SKIPPED: [&str; 6] = ["head", "script", "style", "title", "template", "noscript"];

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "div"
            | "p"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "li"
            | "blockquote"
            | "table"
            | "tr"
            | "pre"
            | "hr"
            | "center"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "address"
            | "dl"
            | "dt"
            | "dd"
            | "body"
    )
}

/// Elements without an end tag.
fn is_void(name: &str) -> bool {
    matches!(
        name,
        "br" | "img" | "hr" | "meta" | "link" | "input" | "wbr" | "col" | "area" | "base"
    )
}

fn attribute<'t>(tag: &'t Tag, name: &str) -> Option<&'t str> {
    tag.attrs
        .iter()
        .find(|attribute| &*attribute.name.local == name)
        .map(|attribute| &*attribute.value)
}

impl<'a> Importer<'a> {
    fn new(image: &'a dyn Fn(&str) -> Option<InlineImage>) -> Self {
        Self {
            image,
            text: String::new(),
            runs: Vec::new(),
            paras: Vec::new(),
            images: Vec::new(),
            links: Vec::new(),
            stack: Vec::new(),
            chars: CharStyle::default(),
            para: ParaStyle::default(),
            line_start: 0,
            line_para: None,
            broken: false,
            space: None,
            skipped: 0,
            preformatted: 0,
            list_depth: 0,
        }
    }

    fn push(&mut self, text: &str, style: CharStyle) {
        self.text.push_str(text);
        self.runs.push((text.len(), style));
    }

    /// Ends the line being written.
    fn end_line(&mut self) {
        self.push("\n", CharStyle::default());
        let para = self.line_para.take().unwrap_or(self.para);
        self.paras.push(para);
        self.line_start = self.text.len();
        self.broken = false;
        self.space = None;
    }

    /// Starts on a line of its own, when the current one has anything.
    fn fresh_line(&mut self) {
        if self.broken || self.text.len() > self.line_start {
            self.end_line();
        }
        self.space = None;
    }

    fn text(&mut self, text: &str) {
        if self.skipped > 0 {
            return;
        }
        if self.preformatted > 0 {
            for (ix, line) in text.split('\n').enumerate() {
                if ix > 0 {
                    self.line_break();
                }
                self.word(line);
            }
            return;
        }
        for (ix, word) in text.split([' ', '\t', '\n', '\r', '\u{c}']).enumerate() {
            // Written before the next word, so none is left at the end of a line.
            if ix > 0 {
                self.space.get_or_insert(self.chars);
            }
            self.word(word);
        }
    }

    fn word(&mut self, word: &str) {
        // Characters the editor gives another meaning to.
        let word = word.replace('\u{a0}', " ").replace(IMAGE_CHAR, "");
        if word.is_empty() {
            return;
        }
        if self.broken {
            self.end_line();
        }
        let start_of_line = self.text.len() == self.line_start;
        if start_of_line {
            self.line_para = Some(self.para);
        }
        if let Some(style) = self.space.take().filter(|_| !start_of_line) {
            self.push(" ", style);
        }
        self.push(&word, self.chars);
    }

    fn line_break(&mut self) {
        if self.broken {
            self.end_line();
        }
        self.broken = true;
        self.line_para.get_or_insert(self.para);
    }

    fn open(&mut self, tag: &Tag) {
        let name: &str = &tag.name;
        if SKIPPED.contains(&name) {
            if !tag.self_closing {
                self.skipped += 1;
            }
            return;
        }
        if self.skipped > 0 {
            return;
        }
        match name {
            "br" => return self.line_break(),
            "img" => return self.image(tag),
            "td" | "th" => {
                self.space.get_or_insert(self.chars);
            }
            "p" if self.paras.last().is_some() && self.ends_with_text() => {
                self.fresh_line();
                self.end_line();
            }
            _ if is_block(name) => self.fresh_line(),
            _ => {}
        }
        if name == "hr" {
            self.word("—————");
            return self.fresh_line();
        }
        if is_void(name) || self.stack.len() >= 256 {
            return;
        }
        let mut open = Open {
            name: name.to_string(),
            chars: self.chars,
            para: self.para,
            link: None,
        };
        match name {
            "b" | "strong" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.chars.bold = true,
            "i" | "em" | "cite" => self.chars.italic = true,
            "u" | "ins" => self.chars.underline = true,
            "pre" => {
                self.preformatted += 1;
                self.chars.family = FontFamily::Mono;
            }
            "code" | "tt" | "kbd" => self.chars.family = FontFamily::Mono,
            "center" => self.para.align = Align::Center,
            "blockquote" => self.para.indent = (self.para.indent + 1).min(MAX_INDENT),
            "ul" | "ol" => {
                self.para.list = Some(if name == "ul" {
                    ListKind::Bullet
                } else {
                    ListKind::Numbered
                });
                if self.list_depth > 0 {
                    self.para.indent = (self.para.indent + 1).min(MAX_INDENT);
                }
                self.list_depth = self.list_depth.saturating_add(1);
            }
            "a" => {
                if let Some(href) = attribute(tag, "href").filter(|href| can_link(href)) {
                    self.links.push(href.trim().to_string());
                    let ix = self.links.len() - 1;
                    self.chars.link = u32::try_from(ix).ok();
                    open.link = Some(self.text.len());
                }
            }
            "font" => {
                if let Some(color) = attribute(tag, "color").and_then(css_color) {
                    self.chars.color = color;
                }
                if let Some(face) = attribute(tag, "face") {
                    self.chars.family = css_family(face);
                }
            }
            _ => {}
        }
        match name {
            "h1" => self.para.size = TextSize::Huge,
            "h2" | "h3" => self.para.size = TextSize::Large,
            _ => {}
        }
        if let Some(align) = attribute(tag, "align").and_then(css_align) {
            self.para.align = align;
        }
        if let Some(style) = attribute(tag, "style") {
            // A link's own color and underline are what every link looks like.
            self.apply_css(style, name != "a", matches!(name, "ul" | "ol"));
        }
        self.stack.push(open);
    }

    fn ends_with_text(&self) -> bool {
        self.text.len() > self.line_start || !self.text.ends_with("\n\n")
    }

    fn apply_css(&mut self, css: &str, text_look: bool, list: bool) {
        for declaration in css.split(';') {
            let Some((property, value)) = declaration.split_once(':') else {
                continue;
            };
            let value = value.trim().trim_end_matches("!important").trim();
            match property.trim().to_ascii_lowercase().as_str() {
                "font-weight" => {
                    self.chars.bold = value.eq_ignore_ascii_case("bold")
                        || value.parse::<u32>().is_ok_and(|weight| weight >= 600);
                }
                "font-style" => self.chars.italic = value.eq_ignore_ascii_case("italic"),
                "text-decoration" | "text-decoration-line" if text_look => {
                    self.chars.underline = value.to_ascii_lowercase().contains("underline");
                }
                "color" if text_look => {
                    if let Some(color) = css_color(value) {
                        self.chars.color = color;
                    }
                }
                "font-family" => self.chars.family = css_family(value),
                "font-size" => {
                    if let Some(size) = css_size(value) {
                        self.para.size = size;
                    }
                }
                "text-align" => {
                    if let Some(align) = css_align(value) {
                        self.para.align = align;
                    }
                }
                "margin-left" | "margin-right" if !list => self.add_indent(value),
                "margin" if list => {
                    // The right one in a right-to-left list.
                    for side in [1, 3] {
                        if let Some(side) = value.split_whitespace().nth(side) {
                            self.add_indent(side);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn add_indent(&mut self, value: &str) {
        if let Some(px) = value
            .strip_suffix("px")
            .and_then(|px| px.trim().parse::<f32>().ok())
        {
            let levels = (px / INDENT_PX).round().clamp(0.0, f32::from(MAX_INDENT)) as u8;
            self.para.indent = (self.para.indent + levels).min(MAX_INDENT);
        }
    }

    fn close(&mut self, name: &str) {
        if SKIPPED.contains(&name) {
            self.skipped = self.skipped.saturating_sub(1);
            return;
        }
        if self.skipped > 0 {
            return;
        }
        if name == "br" {
            return self.line_break();
        }
        let Some(position) = self.stack.iter().rposition(|open| open.name == name) else {
            return;
        };
        if is_block(name) {
            self.fresh_line();
        }
        while self.stack.len() > position {
            let Some(open) = self.stack.pop() else {
                break;
            };
            match open.name.as_str() {
                "pre" => self.preformatted = self.preformatted.saturating_sub(1),
                "ul" | "ol" => self.list_depth = self.list_depth.saturating_sub(1),
                _ => {}
            }
            if let Some(start) = open.link {
                self.drop_automatic_link(start);
            }
            self.chars = open.chars;
            self.para = open.para;
        }
    }

    /// An address linked to itself is a link anyway, and typing in it should change both.
    fn drop_automatic_link(&mut self, start: usize) {
        let Some(href) = self.chars.link.and_then(|ix| self.links.get(ix as usize)) else {
            return;
        };
        let text = self.text[start.min(self.text.len())..].trim_start();
        let own = link_ranges(text);
        let automatic = matches!(&own[..], [(range, target)]
            if *range == (0..text.len()) && same_target(target, href));
        if automatic {
            let link = self.chars.link;
            for (_, style) in self.runs.iter_mut().rev() {
                if style.link != link {
                    break;
                }
                style.link = None;
            }
        }
    }

    fn image(&mut self, tag: &Tag) {
        let Some(mut image) = attribute(tag, "src").and_then(|src| (self.image)(src.trim())) else {
            return;
        };
        let size = |name| attribute(tag, name).and_then(|value| value.trim().parse::<u32>().ok());
        if let (Some(width), Some(height)) = (size("width"), size("height")) {
            if (1..=4096).contains(&width) && (1..=8192).contains(&height) {
                image.width = width;
                image.height = height;
            }
        }
        self.fresh_line();
        self.line_para = Some(self.para);
        let ix = u32::try_from(self.images.len()).ok();
        self.images.push(image);
        self.push(
            IMAGE_CHAR.encode_utf8(&mut [0; 4]),
            CharStyle {
                image: ix,
                ..Default::default()
            },
        );
        self.end_line();
    }

    fn finish(mut self) -> RichDocument {
        // The last line's break belongs to its block, not to the text.
        if self.broken || self.text.len() > self.line_start {
            self.end_line();
        }
        if self.text.ends_with('\n') {
            self.text.pop();
            if let Some((len, _)) = self.runs.last_mut() {
                *len -= 1;
            }
        }
        if self.paras.is_empty() {
            self.paras.push(ParaStyle::default());
        }
        RichDocument::from_parts(self.text, self.runs, self.paras, self.images, self.links)
    }
}

/// What a link of a message may open: the web and mail, never a script or a local file.
pub fn can_link(href: &str) -> bool {
    let lower = href.trim().to_ascii_lowercase();
    ["http://", "https://", "mailto:", "tel:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme) && lower.len() > scheme.len())
}

fn same_target(a: &str, b: &str) -> bool {
    a.trim_end_matches('/')
        .eq_ignore_ascii_case(b.trim_end_matches('/'))
}

fn css_align(value: &str) -> Option<Align> {
    match value.to_ascii_lowercase().as_str() {
        "left" | "start" => Some(Align::Left),
        "center" => Some(Align::Center),
        "right" | "end" => Some(Align::Right),
        _ => None,
    }
}

/// `Some(None)` is the page's own text color, which black text means.
fn css_color(value: &str) -> Option<Option<u32>> {
    let value = value.trim().to_ascii_lowercase();
    let rgb = if let Some(hex) = value.strip_prefix('#') {
        match hex.len() {
            6 => u32::from_str_radix(hex, 16).ok()?,
            3 => {
                let short = u32::from_str_radix(hex, 16).ok()?;
                let (r, g, b) = (short >> 8 & 0xf, short >> 4 & 0xf, short & 0xf);
                (r * 17) << 16 | (g * 17) << 8 | (b * 17)
            }
            _ => return None,
        }
    } else if let Some(list) = value
        .strip_prefix("rgb(")
        .or_else(|| value.strip_prefix("rgba("))
    {
        let mut parts = list
            .trim_end_matches(')')
            .split([',', ' ', '/'])
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse::<f32>().ok())
            .map(|part| part.clamp(0.0, 255.0) as u32);
        parts.next()? << 16 | parts.next()? << 8 | parts.next()?
    } else {
        match value.as_str() {
            "black" | "windowtext" => 0,
            "white" => 0xffffff,
            "red" => 0xff0000,
            "green" => 0x008000,
            "blue" => 0x0000ff,
            "gray" | "grey" => 0x808080,
            "navy" => 0x000080,
            "orange" => 0xffa500,
            "purple" => 0x800080,
            "teal" => 0x008080,
            _ => return None,
        }
    };
    let near_black = [16, 8, 0].iter().all(|shift| rgb >> shift & 0xff <= 0x22);
    Some((!near_black).then_some(rgb))
}

fn css_size(value: &str) -> Option<TextSize> {
    let value = value.trim().to_ascii_lowercase();
    let number = |suffix: &str| {
        value
            .strip_suffix(suffix)
            .and_then(|number| number.trim().parse::<f32>().ok())
    };
    let scale = match value.as_str() {
        "x-small" | "small" | "xx-small" => 0.8,
        "medium" => 1.0,
        "large" => 1.3,
        "x-large" | "xx-large" => 1.8,
        _ => number("em")
            .or_else(|| number("%").map(|percent| percent / 100.0))
            .or_else(|| number("px").map(|px| px / 14.0))
            .or_else(|| number("pt").map(|pt| pt / 11.0))?,
    };
    Some(if scale <= 0.85 {
        TextSize::Small
    } else if scale < 1.2 {
        TextSize::Normal
    } else if scale < 1.6 {
        TextSize::Large
    } else {
        TextSize::Huge
    })
}

fn css_family(value: &str) -> FontFamily {
    let value = value.to_ascii_lowercase();
    let known = [
        ("arial black", FontFamily::Wide),
        ("arial narrow", FontFamily::Narrow),
        ("comic sans", FontFamily::ComicSans),
        ("garamond", FontFamily::Garamond),
        ("georgia", FontFamily::Georgia),
        ("tahoma", FontFamily::Tahoma),
        ("trebuchet", FontFamily::Trebuchet),
        ("verdana", FontFamily::Verdana),
        ("courier", FontFamily::Mono),
        ("consolas", FontFamily::Mono),
        ("monospace", FontFamily::Mono),
        ("times", FontFamily::Serif),
    ];
    // The first font named is the one meant; the rest stand in for it.
    let first = value.split(',').next().unwrap_or_default().to_string();
    known
        .iter()
        .find(|(name, _)| first.contains(name))
        .map_or(FontFamily::Sans, |(_, family)| *family)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn import(html: &str) -> RichDocument {
        rich_from_html(html, |_| None)
    }

    fn text(html: &str) -> String {
        import(html).text
    }

    fn round_trip(html: &str) -> String {
        import(html).to_html_with(|image| image.name.clone())
    }

    #[test]
    fn lines_come_from_blocks_and_breaks() {
        assert_eq!(text("<div>a</div><div><br></div><div>b</div>"), "a\n\nb");
        assert_eq!(text("a<br>b<br><br>c<br>"), "a\nb\n\nc");
        assert_eq!(text("<div>a<br></div><div>b</div>"), "a\nb");
        assert_eq!(text("<p>a</p><p>b</p>"), "a\n\nb");
        assert_eq!(text("  <div> a \n  b </div>\n"), "a b");
        assert_eq!(text("<pre>a  b\n c</pre>d"), "a  b\n c\nd");
        assert_eq!(
            text("<table><tr><td>a</td><td>b</td></tr><tr><td>c"),
            "a b\nc"
        );
        assert_eq!(text(""), "");
        assert_eq!(text("a &lt;b&gt; &amp;&nbsp;c"), "a <b> & c");
    }

    #[test]
    fn what_is_never_shown_is_left_out() {
        assert_eq!(
            text("<head><title>t</title><style>p{}</style></head><script>x<y</script>ok"),
            "ok"
        );
    }

    #[test]
    fn what_the_editor_writes_comes_back_as_it_was() {
        for html in [
            "<div dir=\"ltr\"><div>a <b>b</b> <i>c</i> <u>d</u></div></div>",
            "<div dir=\"ltr\"><div>a</div><div><br></div><div style=\"text-align:center;\">b</div></div>",
            "<div dir=\"ltr\"><div style=\"margin-left:80px;font-size:1.3em;\">x</div></div>",
            "<div dir=\"ltr\"><div><span style=\"font-family:Georgia,serif;color:#cc0000;\">x</span></div></div>",
            "<div dir=\"ltr\"><div><a href=\"https://x.test/?a=1&amp;b=2\">see</a> it</div></div>",
            "<div dir=\"ltr\"><div>at <a href=\"https://x.test\">https://x.test</a> now</div></div>",
            "<div dir=\"ltr\"><ul style=\"margin:0 0 0 40px;padding-left:24px\"><li>a</li><li>b</li></ul><div>c</div></div>",
            "<div dir=\"ltr\"><ol style=\"margin:0 0 0 0px;padding-left:24px\"><li>a</li></ol></div>",
            "<div dir=\"ltr\"><div dir=\"rtl\" style=\"margin-right:40px;\">أ</div></div>",
            "<div dir=\"ltr\"><ul dir=\"rtl\" style=\"margin:0 40px 0 0;padding-right:24px\"><li dir=\"rtl\">أ</li></ul></div>",
        ] {
            assert_eq!(round_trip(html), html);
        }
    }

    #[test]
    fn an_address_linked_to_itself_is_not_a_made_link() {
        let document = import("<a href=\"https://x.test/\">https://x.test</a>");
        assert!(document.rich.link_at(&document.text, 3).is_none());
        let document = import("<a href=\"https://y.test/\">https://x.test</a>");
        assert!(document.rich.link_at(&document.text, 3).is_some());
        let document = import("<a href=\"javascript:alert(1)\">x</a>");
        assert!(document.rich.is_plain());
    }

    #[test]
    fn nested_lists_indent() {
        let document = import("<ul><li>a<ul><li>b</li></ul></li><li>c</li></ul>");
        assert_eq!(document.text, "a\nb\nc");
        let indents: Vec<u8> = (0..3).map(|line| document.rich.para(line).indent).collect();
        assert_eq!(indents, [0, 1, 0]);
    }

    #[test]
    fn images_come_on_their_own_line_at_the_size_given() {
        let picture = InlineImage::new("p.png", "image/png", vec![1u8], 100, 50);
        let document = rich_from_html(
            "a<img src=\"cid:p\" width=\"20\" height=\"10\">b<img src=\"cid:unknown\">",
            |src| (src == "cid:p").then(|| picture.clone()),
        );
        assert_eq!(document.text, format!("a\n{IMAGE_CHAR}\nb"));
        let images = document.images();
        assert_eq!((images[0].width, images[0].height), (20, 10));
    }

    #[test]
    fn colors_sizes_and_fonts_are_the_nearest_the_editor_has() {
        assert_eq!(css_color("#f00"), Some(Some(0xff0000)));
        assert_eq!(css_color("rgb(17, 85, 204)"), Some(Some(0x1155cc)));
        assert_eq!(css_color("#222222"), Some(None));
        assert_eq!(css_color("var(--x)"), None);
        assert_eq!(css_size("10px"), Some(TextSize::Small));
        assert_eq!(css_size("11pt"), Some(TextSize::Normal));
        assert_eq!(css_size("150%"), Some(TextSize::Large));
        assert_eq!(css_size("x-large"), Some(TextSize::Huge));
        assert_eq!(css_size("calc(1px)"), None);
        assert_eq!(css_family("'Courier New',monospace"), FontFamily::Mono);
        assert_eq!(css_family("Arial, 'Times New Roman'"), FontFamily::Sans);
    }

    #[test]
    fn damaged_or_huge_html_never_fails() {
        for html in [
            "<div",
            "</div></p>",
            "<a href=x",
            "<ul></ul>",
            "<b><i></b>x</i>",
        ] {
            import(html);
        }
        assert_eq!(text(&"<div>".repeat(5000)), "");
        let huge = format!("<b>{}</b>", "x ".repeat(MAX_IMPORT_BYTES));
        assert!(import(&huge).rich.is_plain());
    }
}
