//! The page a browser sign-in ends on: served once by `protocols::authorize` from this
//! computer, in the app's language and colors. Nothing in it comes from the network.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use theme::{Appearance, Theme, ThemeColors};

use crate::locale::{Key, Language};
use crate::mail_html::css_color;

const LOGO_PNG: &[u8] = include_bytes!("../../../assets/appIcon/BGMail-256.png");
const CHECK_PATH: &str = "M5 12.5l4.5 4.5L19 7.5";
const CROSS_PATH: &str = "M7 7l10 10M17 7L7 17";

/// `signed_in`: `provider` (its brand) let the user in; otherwise they have to try again.
/// Only that: how the account is doing from there on is for the app to show (user decision).
pub(crate) fn sign_in_page(signed_in: bool, provider: &str, language: Language) -> String {
    let (title, body, tone, mark) = if signed_in {
        (
            Key::SignInPageDoneTitle,
            Key::SignInPageDoneBody,
            "accent",
            CHECK_PATH,
        )
    } else {
        (
            Key::SignInPageFailedTitle,
            Key::SignInPageFailedBody,
            "danger",
            CROSS_PATH,
        )
    };
    let title = title.tr(language);
    let body = body.tr(language).replace("{}", provider);
    let lang = language.code();
    let dir = if language.is_rtl() { "rtl" } else { "ltr" };
    let light = css_variables(Theme::for_appearance(Appearance::Light).colors());
    let dark = css_variables(Theme::for_appearance(Appearance::Dark).colors());
    let logo = STANDARD.encode(LOGO_PNG);
    format!(
        r##"<!doctype html>
<html lang="{lang}" dir="{dir}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>{title} · BGMail</title>
<link rel="icon" href="data:image/png;base64,{logo}">
<style>
:root {{ {light} }}
@media (prefers-color-scheme: dark) {{ :root {{ {dark} }} }}
* {{ box-sizing: border-box; margin: 0; }}
body {{
  min-height: 100vh; display: grid; place-items: center; padding: 24px;
  font: 16px/1.55 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif;
  color: var(--text);
  background: radial-gradient(70rem 36rem at 50% -8rem,
    color-mix(in srgb, var(--accent) 20%, transparent), transparent) var(--background);
}}
main {{
  width: 100%; max-width: 460px; padding: 44px 36px 40px; text-align: center;
  background: var(--surface); border: 1px solid var(--border); border-radius: 20px;
  box-shadow: 0 24px 60px rgb(0 0 0 / .16);
  animation: rise .4s ease-out both;
}}
.logo {{ position: relative; width: 104px; height: 104px; margin: 0 auto 28px; }}
.logo img {{ width: 100%; height: 100%; display: block; }}
.mark {{
  position: absolute; inset-inline-end: -8px; bottom: -8px; width: 40px; height: 40px;
  padding: 6px; border-radius: 50%; border: 4px solid var(--surface);
  background: var(--{tone}); animation: pop .45s .25s cubic-bezier(.3, 1.6, .6, 1) both;
}}
.mark svg {{ width: 100%; height: 100%; display: block; }}
h1 {{ font-size: 26px; line-height: 1.25; font-weight: 700; margin-bottom: 10px; }}
p {{ color: var(--muted); text-wrap: balance; }}
@keyframes rise {{ from {{ opacity: 0; transform: translateY(12px); }} }}
@keyframes pop {{ from {{ transform: scale(0); }} }}
@media (prefers-reduced-motion: reduce) {{ main, .mark {{ animation: none; }} }}
</style>
</head>
<body>
<main>
<div class="logo">
<img src="data:image/png;base64,{logo}" alt="BGMail">
<div class="mark"><svg viewBox="0 0 24 24" fill="none" stroke="var(--on-accent)" stroke-width="3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="{mark}"/></svg></div>
</div>
<h1>{title}</h1>
<p>{body}</p>
</main>
</body>
</html>
"##
    )
}

fn css_variables(colors: &ThemeColors) -> String {
    [
        ("background", colors.background),
        ("surface", colors.surface_background),
        ("border", colors.border),
        ("text", colors.text),
        ("muted", colors.text_muted),
        ("accent", colors.accent),
        ("on-accent", colors.text_on_accent),
        ("danger", colors.danger),
    ]
    .map(|(name, color)| format!("--{name}: {};", css_color(color)))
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
        assert!(page.contains("<img src=\"data:image/png;base64,iVBOR"));
        assert!(!page.contains("http"), "nothing from the network");
        assert!(!page.contains("<script"));
    }

    #[test]
    fn both_themes_give_the_page_its_colors() {
        let light = css_variables(Theme::for_appearance(Appearance::Light).colors());
        let dark = css_variables(Theme::for_appearance(Appearance::Dark).colors());
        assert_ne!(light, dark);
        let page = sign_in_page(true, "Google", Language::English);
        assert!(page.contains(&light) && page.contains(&dark));
    }
}
