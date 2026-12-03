//! The page a browser sign-in ends on: served once by `protocols::authorize` from this
//! computer, in the app's language and with the look of BGMail's homepage. Nothing in it
//! comes from the network.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use theme::{Appearance, BrandColors, Theme};

use crate::locale::{Key, Language};
use crate::mail_html::{css_color, css_color_alpha};

const LOGO_SVG: &[u8] = include_bytes!("../../../assets/appIcon/BGMail.svg");
/// The homepage's typeface, for the languages in Latin letters; the others take the
/// system's, as there.
const FONT_REGULAR: &[u8] =
    include_bytes!("../../../assets/fonts/ibm-plex-sans/ibm-plex-sans-latin-400.woff2");
const FONT_SEMIBOLD: &[u8] =
    include_bytes!("../../../assets/fonts/ibm-plex-sans/ibm-plex-sans-latin-600.woff2");
const CHECK_PATH: &str = "M5 12.5l4.5 4.5L19 7.5";
const CROSS_PATH: &str = "M7 7l10 10M17 7L7 17";

/// `signed_in`: `provider` (its brand) let the user in; otherwise they have to try again.
/// Only that: how the account is doing from there on is for the app to show (user decision).
pub(crate) fn sign_in_page(signed_in: bool, provider: &str, language: Language) -> String {
    let (title, body, outcome, mark) = if signed_in {
        (
            Key::SignInPageDoneTitle,
            Key::SignInPageDoneBody,
            "done",
            CHECK_PATH,
        )
    } else {
        (
            Key::SignInPageFailedTitle,
            Key::SignInPageFailedBody,
            "failed",
            CROSS_PATH,
        )
    };
    let title = title.tr(language);
    let body = body.tr(language).replace("{}", provider);
    let lang = language.code();
    let dir = if language.is_rtl() { "rtl" } else { "ltr" };
    let light = css_variables(Appearance::Light);
    let dark = css_variables(Appearance::Dark);
    let logo = STANDARD.encode(LOGO_SVG);
    let regular = STANDARD.encode(FONT_REGULAR);
    let semibold = STANDARD.encode(FONT_SEMIBOLD);
    format!(
        r##"<!doctype html>
<html lang="{lang}" dir="{dir}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>{title} · BGMail</title>
<link rel="icon" href="data:image/svg+xml;base64,{logo}">
<style>
@font-face {{ font-family: "IBM Plex Sans"; font-weight: 400; src: url(data:font/woff2;base64,{regular}) format("woff2"); }}
@font-face {{ font-family: "IBM Plex Sans"; font-weight: 600; src: url(data:font/woff2;base64,{semibold}) format("woff2"); }}
:root {{ {light} }}
@media (prefers-color-scheme: dark) {{ :root {{ {dark} }} }}
* {{ box-sizing: border-box; margin: 0; }}
body {{
  min-height: 100vh; min-height: 100dvh; display: flex; flex-direction: column; overflow-x: clip;
  font: 16px/1.6 "IBM Plex Sans", -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  -webkit-font-smoothing: antialiased; color: var(--text);
  background:
    radial-gradient(46% 62% at 34% 104%, var(--glow), transparent) no-repeat,
    radial-gradient(44% 58% at 68% 106%, var(--glow-violet), transparent) no-repeat,
    var(--background);
}}
header {{ border-bottom: 1px solid var(--border); }}
.brand {{
  display: flex; align-items: center; gap: 10px; height: 64px; max-width: 1264px;
  margin-inline: auto; padding-inline: clamp(20px, 4vw, 40px); font-size: 17px; font-weight: 600;
}}
.brand img {{ width: 28px; height: 28px; display: block; }}
main {{
  flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center;
  padding: 40px clamp(20px, 4vw, 40px) 18vh; text-align: center;
  animation: rise .9s cubic-bezier(.2, .8, .2, 1) both;
}}
.mark {{
  width: 56px; height: 56px; padding: 14px; margin-bottom: 28px; border-radius: 16px;
  background: linear-gradient(180deg, var(--button-start), var(--button-end));
  box-shadow: 0 10px 28px color-mix(in srgb, var(--button-end) 28%, transparent);
}}
.failed .mark {{ background: var(--danger); box-shadow: none; }}
.mark svg {{ width: 100%; height: 100%; display: block; }}
h1 {{
  max-width: 13em; font-size: clamp(40px, 6.2vw, 80px); line-height: 1.04; font-weight: 600;
  letter-spacing: -.038em; text-wrap: balance;
}}
.done h1 {{
  padding-bottom: .12em; color: transparent; background-clip: text; -webkit-background-clip: text;
  background-image: linear-gradient(95deg, var(--gradient-start), var(--gradient-end));
}}
p {{
  max-width: 41rem; margin-top: clamp(14px, 1.6vw, 20px); color: var(--text-secondary);
  font-size: clamp(17px, 1.5vw, 21px); line-height: 1.5; text-wrap: balance;
}}
:is(:lang(ar), :lang(hi)) h1 {{ letter-spacing: 0; }}
:is(:lang(ar), :lang(hi), :lang(zh), :lang(ja), :lang(ko)) h1 {{ line-height: 1.25; }}
:lang(ko) {{ word-break: keep-all; }}
@keyframes rise {{ from {{ opacity: 0; transform: translateY(24px); }} }}
@media (prefers-reduced-motion: reduce) {{ main {{ animation: none; }} }}
</style>
</head>
<body>
<header><div class="brand"><img src="data:image/svg+xml;base64,{logo}" alt=""><span>BGMail</span></div></header>
<main class="{outcome}">
<div class="mark"><svg viewBox="0 0 24 24" fill="none" stroke="var(--button-text)" stroke-width="3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="{mark}"/></svg></div>
<h1>{title}</h1>
<p>{body}</p>
</main>
</body>
</html>
"##
    )
}

fn css_variables(appearance: Appearance) -> String {
    let brand = BrandColors::for_appearance(appearance);
    [
        ("background", brand.background),
        ("border", brand.border),
        ("text", brand.text),
        ("text-secondary", brand.text_secondary),
        ("gradient-start", brand.gradient_start),
        ("gradient-end", brand.gradient_end),
        ("button-start", brand.button_start),
        ("button-end", brand.button_end),
        ("button-text", brand.button_text),
        ("glow", brand.glow),
        ("glow-violet", brand.glow_violet),
        ("danger", Theme::for_appearance(appearance).colors().danger),
    ]
    .map(|(name, color)| {
        let color = match color.a {
            a if a < 1.0 => css_color_alpha(color, a),
            _ => css_color(color),
        };
        format!("--{name}: {color};")
    })
    .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_speaks_the_language_of_the_app() {
        for language in Language::ALL {
            let page = sign_in_page(true, "Google", language);
            assert!(page.contains(Key::SignInPageDoneTitle.tr(language)));
            assert!(page.contains(&Key::SignInPageDoneBody.tr(language).replace("{}", "Google")));
            assert!(page.contains(&format!("lang=\"{}\"", language.code())));
            assert_eq!(page.contains("dir=\"rtl\""), language.is_rtl());
        }
        let failed = sign_in_page(false, "Google", Language::Portuguese);
        assert!(failed.contains(Key::SignInPageFailedTitle.tr(Language::Portuguese)));
        assert!(!failed.contains(Key::SignInPageDoneTitle.tr(Language::Portuguese)));
    }

    #[test]
    fn the_page_has_the_logo_and_loads_nothing() {
        let page = sign_in_page(true, "Google", Language::English);
        assert!(page.contains("<img src=\"data:image/svg+xml;base64,"));
        assert!(!page.contains("://"), "nothing from the network");
        assert!(!page.contains("<script"));
    }

    #[test]
    fn both_themes_give_the_page_its_colors() {
        let light = css_variables(Appearance::Light);
        let dark = css_variables(Appearance::Dark);
        assert_ne!(light, dark);
        let page = sign_in_page(true, "Google", Language::English);
        assert!(page.contains(&light) && page.contains(&dark));
        assert!(
            light.contains("--glow: rgba("),
            "the glow lets the page through"
        );
    }
}
