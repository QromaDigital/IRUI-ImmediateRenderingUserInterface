//! IME preedit preview and multi-script wrapping regression corpus
//! (List 2 Section C).

use irui_core::core::wrap_lines;
use irui_core::text_edit::EditState;

#[test]
fn ime_preedit_preview_preserves_buffer_and_clamps_utf8() {
    let text = String::from("hello world");
    let mut state = EditState::default();
    state.set_cursor(&text, 6, false);

    let (preview, caret, range) = state.preedit_preview(&text, "にほんご", Some(6));
    assert_eq!(preview, "hello にほんごworld");
    assert_eq!(&preview[range], "にほんご");
    assert_eq!(caret, 6 + "にほ".len());

    // Selection replacement via preedit does not split UTF-8 characters.
    state.set_cursor(&text, 5, true);
    let (replaced, _, rep_range) = state.preedit_preview(&text, "日本語", None);
    assert_eq!(replaced, "hello日本語world");
    assert_eq!(&replaced[rep_range], "日本語");
    assert_eq!(text, "hello world");
}

#[test]
fn multi_script_wrap_never_panics_or_splits_utf8() {
    let samples = [
        "The quick brown fox jumps over the lazy dog.",
        "日本語のテキスト折り返しテスト",
        "مرحبا بالعالم هذا اختبار",
        "café naïve résumé — 😀🎉🚀",
        "a\nb\n\nc",
        "",
    ];
    for sample in samples {
        for &max_w in &[1.0f32, 12.0, 48.0, 120.0, 400.0] {
            let lines = wrap_lines(sample, max_w, |s| s.chars().count() as f32 * 8.0);
            if !sample.is_empty() {
                assert!(!lines.is_empty(), "empty wrap output for {sample:?}");
            }
            if max_w == 12.0 && sample.chars().count() > 20 {
                assert!(
                    lines.len() > 1,
                    "expected wrap at width {max_w} for {sample:?}"
                );
            }
            let expected_chars: String = sample.chars().filter(|c| !c.is_whitespace()).collect();
            let actual_chars: String = lines
                .iter()
                .flat_map(|l| l.chars())
                .filter(|c| !c.is_whitespace())
                .collect();
            assert_eq!(
                actual_chars, expected_chars,
                "wrap lost chars for {sample:?}"
            );
        }
    }
}
