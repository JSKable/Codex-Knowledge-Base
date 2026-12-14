//! Text-processing functions see arbitrary user and imported text. None of them may panic,
//! whatever the input: run each one over awkward Unicode (characters whose case mapping
//! changes byte length, multi-byte spaces, combining marks, emoji, RTL, unclosed markup).

use codex_server::{ai, automation, common, import, search};

fn nasty() -> Vec<String> {
    let base = [
        "",
        " ",
        "İ",
        "İİİ İncident",
        "ß straße STRASSE",
        "Σίσυφος ΣΊΣΥΦΟΣ",
        "ǅ ǈ ǋ",
        "K Å",
        "\u{3000}\u{3000}indented",
        "\u{00a0}nbsp",
        "e\u{301}\u{301}\u{301}",
        "👩‍👩‍👧 🏳️‍🌈 emoji",
        "שלום عربى mixed RTL",
        "<",
        "<<b>",
        "<a href=\"",
        "</>",
        "&amp",
        "@",
        "@İ",
        "[",
        "[x](",
        "```",
        "  ```\n\u{3000}x\n  ```",
        "# ",
        "######İ",
        "1)",
        "1. İ",
        "→",
        "2024-01-0é",
        "2024-01-05",
        "$1,000 İ: 5k",
        "a -> b -> İ",
        "\u{feff}bom",
        "\u{200b}zero width",
        "\0nul",
        "\r\n\r\n",
    ];
    let mut v: Vec<String> = base.iter().map(|s| s.to_string()).collect();
    for a in base {
        for b in ["İİİİ", "\u{3000}", "é", "<b>", "\""] {
            v.push(format!("{b}{a}{b}"));
            v.push(format!("{}{a}", b.repeat(70)));
        }
    }
    v
}

#[test]
fn text_functions_never_panic() {
    let conn = codex_server::db::open(std::path::Path::new(":memory:")).unwrap();
    let unknown = |_: &str| import::markdown::Link::Unknown;
    for s in nasty() {
        for q in ["İ", "incident", "e", "", "ß", "<"] {
            let _ = search::snippet_for(&s, q);
            let _ = codex_core::text::find_ignore_case(&s, q);
            let _ = ai::find_acronym(&s, q);
        }
        let _ = common::sanitize_inline(&s);
        let _ = automation::parse_text(&conn, &s);
        let _ = automation::parse_text(
            &conn,
            &format!("when a page is titled \"{s}\", label it as {s}"),
        );
        let _ = import::markdown::parse(&s, &unknown);
        let _ = import::markdown::inline(&s, &unknown);
        let _ = import::parse_date(&s);
        let _ = ai::summarize_local(&s, 3);
        let _ = ai::answer_local(&s, &[(s.clone(), s.clone())]);
        let _ = ai::improve_local(&s);
        let _ = ai::chart_from_text(&s);
        let _ = ai::flow_from_text(&s);
        let _ = ai::draft_local(&s);
    }
}
