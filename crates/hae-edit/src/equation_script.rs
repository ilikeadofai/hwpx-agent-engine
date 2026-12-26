//! Bounded analysis of HWP equation-script font-command prefixes.
//!
//! The native HWP equation lexer (pinned rhwp 0.8.7,
//! `src/renderer/equation/tokenizer.rs::read_command`) consumes a font-style
//! keyword when the exact-case token `rm`, `RM`, `it`, `IT`, `bold` or `BOLD`
//! is immediately followed by an ASCII alphanumeric character. For example
//! `RMS` is tokenized as the `RM` command followed by `S`; the case-sensitive
//! lookalike `Rm` is not split. A delimited command (`rm {S}`, `rm{S}`, `rm S`,
//! `rm` at end of script) is intentional and is not flagged.
//!
//! This module re-derives only that bounded prefix rule for a warning. It is
//! not a complete HWP equation parser: it does not translate LaTeX, it does
//! not reject a script, and it never rewrites one. The lexer's own glued
//! command lists (`times`, `over`, `sqrt`, the glue-safe function list) are
//! modelled only far enough to find a following font-command token; the
//! whole-run keyword guard of `longest_keyword_prefix` is not reproduced
//! (see [`scan`] for the exact limitation).
//!
//! Token starts are re-derived from the pinned top-level dispatch, not by
//! looking at the previous scalar: a digit starts `read_number` (ASCII digits,
//! then an optional `.` immediately followed by at least one digit), and a
//! following ASCII letter starts a fresh `read_command`. That is why `1RMS`
//! is `1` + `RM` + `S` while `x1RMS` is one command run.
//!
//! The warning is deliberately conservative about interpretation: it says the
//! lexer splits the token, not that the formula is wrong and not that a
//! particular preview will always paint a particular glyph.
use hae_diag::{Code, Diagnostic, Stage};
use serde_json::json;

/// Largest number of occurrences described in one diagnostic.
pub const MAX_OCCURRENCES: usize = 8;
/// Largest remainder snippet, in Unicode scalar values.
pub const MAX_SNIPPET_CHARS: usize = 24;
/// Largest prefix of a script this diagnostic scans. The request itself is
/// already bounded by the engine's request-byte limit; this cap keeps the
/// scanner and its offset table small and makes the truncation explicit.
pub const MAX_SCAN_CHARS: usize = 65_536;

/// Exact-case font-style commands consumed by the pinned lexer.
const FONT_COMMANDS: [&str; 6] = ["bold", "it", "rm", "RM", "IT", "BOLD"];

/// Exact-case operator keywords that are split before a glued operand. They
/// are not warnings themselves; they are cursor advances so a font command in
/// the remainder can still be found.
const SPLIT_KEYWORDS: [&str; 4] = ["times", "sim", "TIMES", "SIM"];

/// `read_command`'s glued-keyword allowlist (`GLUE_SAFE` in the pinned lexer).
/// Kept in the same order and compared case-insensitively, as the native
/// `is_glue_safe` does.
const GLUE_SAFE: [&str; 39] = [
    "sinh",
    "cosh",
    "tanh",
    "coth",
    "sech",
    "csch",
    "sin",
    "cos",
    "tan",
    "sec",
    "csc",
    "cot",
    "overrightarrow",
    "overleftarrow",
    "widehat",
    "widetilde",
    "overline",
    "underline",
    "bar",
    "vec",
    "hat",
    "tilde",
    "dot",
    "ddot",
    "acute",
    "grave",
    "check",
    "breve",
    "leq",
    "geq",
    "neq",
    "triangle",
    "angle",
    "cap",
    "cup",
    "cdots",
    "ldots",
    "vdots",
    "ddots",
];

/// Longest entry in [`GLUE_SAFE`] (`overrightarrow` / `overleftarrow`), in
/// Unicode scalar values.
///
/// The glue-safe split is a **prefix** rule: no allowlisted keyword longer than
/// this can match, so the search can stop at this length instead of testing
/// every suffix-shaped prefix of a long identifier. `glue_keyword_bound_covers_
/// the_allowlist` keeps this constant equal to the actual table maximum.
const MAX_GLUE_SAFE_CHARS: usize = 14;

/// Test-only count of character comparisons performed by the scanner.
///
/// The scanner is O(script length) by construction. The counter makes that
/// claim executable without a compiler-independent timer: a regression back to
/// a whole-run prefix search would multiply the count quadratically. The
/// production build compiles [`count_check`] to nothing.
#[cfg(test)]
mod work_counter {
    use std::cell::Cell;

    thread_local! {
        static CHECKS: Cell<u64> = const { Cell::new(0) };
    }

    pub(super) fn reset() {
        CHECKS.with(|checks| checks.set(0));
    }

    pub(super) fn get() -> u64 {
        CHECKS.with(Cell::get)
    }

    pub(super) fn bump() {
        CHECKS.with(|checks| checks.set(checks.get() + 1));
    }
}

#[inline(always)]
fn count_check() {
    #[cfg(test)]
    work_counter::bump();
}

/// One font-command token start that the pinned lexer splits from a glued
/// identifier. Offsets are zero-based Unicode scalar values; UTF-8 byte
/// offsets are carried separately for consumers that address script bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontPrefix {
    /// The exact-case command consumed by the lexer (`rm`, `RM`, `it`, ...).
    pub command: &'static str,
    /// Codepoint offset of the command's first character.
    pub offset: usize,
    /// Codepoint offset one past the command.
    pub end: usize,
    /// UTF-8 byte offset of the command's first byte.
    pub utf8_offset: usize,
    /// UTF-8 byte offset one past the command.
    pub utf8_end: usize,
    /// The ASCII alphanumeric character immediately after the command.
    pub next: char,
}

fn is_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn matches_at(chars: &[char], at: usize, word: &str) -> bool {
    let mut i = at;
    for c in word.chars() {
        count_check();
        if chars.get(i).copied() != Some(c) {
            return false;
        }
        i += 1;
    }
    true
}

fn matches_at_ascii_ci(chars: &[char], at: usize, word: &str) -> bool {
    let mut i = at;
    for c in word.chars() {
        count_check();
        match chars.get(i).copied() {
            Some(got) if got.eq_ignore_ascii_case(&c) => i += 1,
            _ => return false,
        }
    }
    true
}

/// Case-insensitive ASCII comparison of one bounded candidate prefix against
/// one allowlisted glue keyword. No allocation: the candidate is a slice of the
/// already-collected script, and `word` is a static table entry.
fn glue_prefix_matches(chars: &[char], at: usize, len: usize, word: &str) -> bool {
    if word.chars().count() != len {
        return false;
    }
    for (offset, expected) in word.chars().enumerate() {
        count_check();
        if !chars[at + offset].eq_ignore_ascii_case(&expected) {
            return false;
        }
    }
    true
}

/// The longest allowlisted glue-safe prefix at `at` that leaves a non-empty
/// remainder, or `None`. Bounded by [`MAX_GLUE_SAFE_CHARS`], so the cost per
/// candidate position is a constant independent of the run length.
fn glue_safe_len(chars: &[char], at: usize, end: usize) -> Option<usize> {
    let len = end.saturating_sub(at);
    let max = len.saturating_sub(1).min(MAX_GLUE_SAFE_CHARS);
    (2..=max).rev().find(|&k| {
        GLUE_SAFE
            .iter()
            .any(|&word| glue_prefix_matches(chars, at, k, word))
    })
}

/// The glued-split length the native `read_command` would consume before
/// re-tokenizing the remainder, or `None` when the run is not split.
fn split_len(chars: &[char], at: usize, end: usize) -> Option<usize> {
    // OVER/ATOP: split when followed by a digit, or by a short (<=2) ASCII
    // alphanumeric operand. This mirrors the pinned #1122/#1204-E rule.
    for kw in ["over", "atop"] {
        if matches_at_ascii_ci(chars, at, kw) {
            let after = at + kw.len();
            let split = match chars.get(after).copied() {
                Some(c) if c.is_ascii_digit() => true,
                Some(c) if c.is_ascii_alphabetic() => end.saturating_sub(after) <= 2,
                _ => false,
            };
            if split {
                return Some(kw.len());
            }
        }
    }

    // Font-style and times/sim keywords are split whenever the next character
    // is ASCII alphanumeric. Only the font six are warning candidates.
    for kw in FONT_COMMANDS.iter().chain(SPLIT_KEYWORDS.iter()).copied() {
        if matches_at(chars, at, kw) {
            let after = at + kw.chars().count();
            if after < end && is_alnum(chars[after]) {
                return Some(kw.chars().count());
            }
        }
    }

    // ROOT/SQRT and relational keywords split only before a digit.
    for kw in ["root", "sqrt", "ROOT", "SQRT", "GEQ", "LEQ", "GE", "LE"] {
        if matches_at(chars, at, kw) {
            let after = at + kw.chars().count();
            if after < end && chars[after].is_ascii_digit() {
                return Some(kw.chars().count());
            }
        }
    }

    // PRIME splits before an alphanumeric character.
    for kw in ["prime", "PRIME"] {
        if matches_at(chars, at, kw) {
            let after = at + kw.chars().count();
            if after < end && is_alnum(chars[after]) {
                return Some(kw.chars().count());
            }
        }
    }

    // Glued keyword allowlist: longest allowlisted prefix, at least 2 chars,
    // with a non-empty remainder. The native whole-run keyword guard is not
    // reproduced; no allowlisted whole keyword leaves a remainder that starts
    // with a font command in the pinned command tables.
    //
    // The search is bounded by the longest table entry. A previous revision
    // built every prefix string from `len - 1` down to 2, which is O(run²)
    // time and allocations for a long identifier; this is an exact bound, not
    // an early cap, so no allowlisted warning can be dropped.
    glue_safe_len(chars, at, end)
}

/// Scan one ASCII alphanumeric run, recording each font-command prefix the
/// pinned lexer would split. `start..end` is the run's codepoint range.
fn scan_run(
    chars: &[char],
    byte_at: &[usize],
    start: usize,
    end: usize,
    out: &mut Vec<FontPrefix>,
) {
    let mut p = start;
    while p < end {
        // A split can expose a number token (for example `over1RMS`). The
        // number is read by `read_number`, then the next call starts at the
        // following alphabetic character; skip non-alphabetic positions here.
        if !chars[p].is_ascii_alphabetic() {
            p += 1;
            continue;
        }
        let Some(len) = split_len(chars, p, end) else {
            break;
        };
        let word: String = chars[p..p + len].iter().copied().collect();
        if let Some(&command) = FONT_COMMANDS.iter().find(|&&c| c == word.as_str()) {
            let after = p + len;
            if after < end && is_alnum(chars[after]) {
                out.push(FontPrefix {
                    command,
                    offset: p,
                    end: after,
                    utf8_offset: byte_at[p],
                    utf8_end: byte_at[after],
                    next: chars[after],
                });
            }
        }
        p += len;
    }
}

/// End of the native `read_number` token starting at `at`.
///
/// The pinned `read_number` consumes ASCII digits, and only then an optional
/// `.` **that is immediately followed by an ASCII digit**, plus that digit
/// run. A dot without a following digit is a separate `Symbol` token.
fn number_end(chars: &[char], at: usize) -> usize {
    let mut i = at;
    while i < chars.len() && chars[i].is_ascii_digit() {
        count_check();
        i += 1;
    }
    if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
        count_check();
        i += 1; // '.'
        while i < chars.len() && chars[i].is_ascii_digit() {
            count_check();
            i += 1;
        }
    }
    i
}

/// All font-command prefix splits in script order.
///
/// Quoted `"..."` spans are skipped because the native tokenizer emits one
/// `Quoted` token for them. Each loop iteration consumes exactly one top-level
/// native token: a quote span, a number (`read_number`: digits + the supported
/// decimal form), an ASCII command run, or one non-alphanumeric scalar. An
/// ASCII alpha run therefore starts only at a real token boundary even when the
/// previous token ended in a digit (`1RMS` → `1` + `RM` + `S`), while a digit
/// inside a command run stays part of that run (`x1RMS` is one command).
///
/// Known false negatives are the whole-run keyword guard and scripts containing
/// a backslash (the engine's notation gate already refuses backslash, quotes
/// and control notation).
pub fn scan(script: &str) -> Vec<FontPrefix> {
    let chars: Vec<char> = script.chars().take(MAX_SCAN_CHARS).collect();
    let mut byte_at = Vec::with_capacity(chars.len() + 1);
    let mut byte = 0usize;
    for c in &chars {
        byte_at.push(byte);
        byte += c.len_utf8();
    }
    byte_at.push(byte);

    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '"' {
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                count_check();
                i += 1;
            }
            if i < chars.len() {
                count_check();
                i += 1;
            }
            continue;
        }
        // A digit at the current token position is a native Number token. After
        // it the tokenizer calls `next_token` again, so the following letter is
        // a fresh `read_command` start even though the previous scalar is a
        // digit. Do not generalize this to an alpha after *any* digit: a digit
        // inside an alpha run never starts a token.
        if chars[i].is_ascii_digit() {
            i = number_end(&chars, i);
            continue;
        }
        if chars[i].is_ascii_alphabetic() {
            let mut end = i;
            while end < chars.len() && is_alnum(chars[end]) {
                count_check();
                end += 1;
            }
            scan_run(&chars, &byte_at, i, end, &mut out);
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// A bounded, single-line rendering of the remainder after a command.
fn bounded_remainder(script: &str, byte_end: usize, max_chars: usize) -> (String, bool) {
    let rest = script.get(byte_end..).unwrap_or("");
    let mut out = String::new();
    let mut truncated = false;
    for (n, c) in rest.chars().enumerate() {
        if n == max_chars {
            truncated = true;
            break;
        }
        // The notation gate already refuses controls; keep this defensive for
        // direct callers and future gates.
        if c.is_control() {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    (out, truncated)
}

/// Build the bounded warning for a script, or an empty vector.
///
/// At most [`MAX_OCCURRENCES`] occurrences are described. The script itself is
/// never included: only the command, codepoint/UTF-8 offsets, the immediate
/// next character and a bounded remainder snippet. The detail object is small
/// even for a request at the engine's request-byte ceiling.
pub fn diagnostics(script: &str) -> Vec<Diagnostic> {
    let found = scan(script);
    if found.is_empty() {
        return Vec::new();
    }
    let total = found.len();
    let script_codepoints = script.chars().count();
    let scan_truncated = script_codepoints > MAX_SCAN_CHARS;
    let mut occurrences = Vec::new();
    for item in found.iter().take(MAX_OCCURRENCES) {
        let (remainder, remainder_truncated) =
            bounded_remainder(script, item.utf8_end, MAX_SNIPPET_CHARS);
        occurrences.push(json!({
            "command": item.command,
            "offset": item.offset,
            "end": item.end,
            "utf8Offset": item.utf8_offset,
            "utf8End": item.utf8_end,
            "next": item.next.to_string(),
            "remainder": remainder,
            "remainderTruncated": remainder_truncated,
        }));
    }
    let first = &found[0];
    let message = format!(
        "equation script has the font-style command token \"{}\" immediately before ASCII alphanumeric character '{}'; the pinned HWP equation lexer consumes \"{}\" as a command and starts a separate token at '{}'. If the letters are an identifier, brace each letter (for example {{R}}{{M}}{{S}}); if the font command is intended, delimit it (for example \"rm {{S}}\" or \"rm{{S}}\"). This is a warning only: the script and document are unchanged.",
        first.command,
        first.next,
        first.command,
        first.next,
    );
    vec![
        Diagnostic::error(Code::EquationFontPrefixAmbiguous, Stage::Validate, message)
            .with_reason("equation_font_prefix_ambiguous")
            .with_detail(json!({
                "command": first.command,
                "offset": first.offset,
                "utf8Offset": first.utf8_offset,
                "next": first.next.to_string(),
                "occurrenceCount": total,
                "occurrences": occurrences,
                "occurrencesTruncated": total > MAX_OCCURRENCES,
                "maxOccurrences": MAX_OCCURRENCES,
                "maxSnippetChars": MAX_SNIPPET_CHARS,
                "scriptCodePoints": script_codepoints,
                "scannedCodePoints": script.chars().take(MAX_SCAN_CHARS).count(),
                "scanTruncated": scan_truncated,
            })),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(script: &str) -> Vec<(&'static str, usize, usize)> {
        scan(script)
            .into_iter()
            .map(|f| (f.command, f.offset, f.end))
            .collect()
    }

    #[test]
    fn prefix_rule_is_exact_case_and_token_start_only() {
        // The measured user report: "RMS" is RM + S.
        assert_eq!(commands("RMS(x)"), vec![("RM", 0, 2)]);
        assert_eq!(commands("rms"), vec![("rm", 0, 2)]);
        assert_eq!(commands("RmS"), vec![]);
        assert_eq!(commands("rMS"), vec![]);
        assert_eq!(commands("xRMS"), vec![]); // the run starts at x
        assert_eq!(commands("x RMx"), vec![("RM", 2, 4)]);
        // The run starts at x; the native lexer does not re-tokenize xbarRMS.
        assert_eq!(commands("xbarRMS"), vec![]);
        assert_eq!(commands("{RMS}"), vec![("RM", 1, 3)]);
    }

    #[test]
    fn delimited_intentional_commands_are_not_flagged() {
        for s in [
            "rm {S}",
            "rm{S}",
            "rm S",
            "rm",
            "it{x}",
            "bold {x}",
            "RM {S}",
            "{R}{M}{S}",
            "R M S",
            "RM(x)",
            "rm(S)",
            "rm_2",
            "rm^2",
            "rm,",
        ] {
            assert_eq!(commands(s), vec![], "{s:?}");
        }
    }

    #[test]
    fn quoted_unicode_and_non_ascii_boundaries_are_respected() {
        // Quoted text is one Quoted token in the native lexer.
        assert_eq!(commands("\"RMS\""), vec![]);
        assert_eq!(commands("x + \"RMS\" + y"), vec![]);
        // Non-ASCII is not an ASCII alphanumeric continuation.
        assert_eq!(commands("rmé"), vec![]);
        assert_eq!(commands("rm한글"), vec![]);
        assert_eq!(commands("ＲＭＳ"), vec![]);
        assert_eq!(commands("ｒｍＳ"), vec![]);
        // ...but a non-ASCII character before an ASCII run does not hide it.
        assert_eq!(commands("αRMS"), vec![("RM", 1, 3)]);
        assert_eq!(commands("한RMS"), vec![("RM", 1, 3)]);
        assert_eq!(commands("r\u{200B}mS"), vec![]);
        // Multi-byte offsets are reported separately from codepoint offsets.
        let f = &scan("αRMS")[0];
        assert_eq!(f.offset, 1);
        assert_eq!(f.utf8_offset, 2);
        assert_eq!(f.end, 3);
        assert_eq!(f.utf8_end, 4);
    }

    #[test]
    fn common_identifiers_and_lookalikes_are_not_flagged() {
        for s in [
            "format", "term", "alphabet", "argmax", "rootn", "cielo", "BmS", "iTeM", "item",
            "BoldX", "boldx", "italic", "ITEM", "BOLDFACE",
        ] {
            let flagged = !scan(s).is_empty();
            let expected = matches!(s, "item" | "italic" | "ITEM" | "boldx" | "BOLDFACE");
            assert_eq!(flagged, expected, "{s:?}");
        }
    }

    #[test]
    fn chain_splits_are_found_once_each() {
        assert_eq!(commands("rmbarFF"), vec![("rm", 0, 2)]);
        assert_eq!(commands("barRMS"), vec![("RM", 3, 5)]);
        assert_eq!(commands("sinRMS"), vec![("RM", 3, 5)]);
        assert_eq!(commands("rmrmS"), vec![("rm", 0, 2), ("rm", 2, 4)]);
        assert_eq!(commands("over1RMS"), vec![("RM", 5, 7)]);
        assert_eq!(commands("sqrt5RMS"), vec![("RM", 5, 7)]);
        assert_eq!(commands("primeRMS"), vec![("RM", 5, 7)]);
    }

    #[test]
    fn number_token_before_command_is_a_native_token_start() {
        // The top-level `read_number` token ends before the letter, so the
        // following `read_command` consumes the font command. These are the
        // coefficient/subscript forms the first revision missed.
        assert_eq!(commands("1RMS"), vec![("RM", 1, 3)]);
        assert_eq!(commands("1rmS"), vec![("rm", 1, 3)]);
        assert_eq!(commands("2.5RMS"), vec![("RM", 3, 5)]);
        assert_eq!(commands("x_1RMS"), vec![("RM", 3, 5)]);
        assert_eq!(commands("sqrt{1RMS}"), vec![("RM", 6, 8)]);
        assert_eq!(commands("1ITEM"), vec![("IT", 1, 3)]);
        assert_eq!(commands("1BOLDFACE"), vec![("BOLD", 1, 5)]);
        assert_eq!(commands("1boldX"), vec![("bold", 1, 5)]);
        // The same boundary exists after an exposed number token in a split run.
        assert_eq!(commands("OVER1RMS"), vec![("RM", 5, 7)]);
        // UTF-8 offsets remain byte offsets for the new class too.
        let f = &scan("가1RMS")[0];
        assert_eq!((f.offset, f.utf8_offset, f.end, f.utf8_end), (2, 4, 4, 6));
    }

    #[test]
    fn number_prefix_does_not_turn_a_digit_inside_a_run_into_a_start() {
        // A digit *inside* an ASCII alphanumeric command run does not start a
        // new token; the native reader consumes the whole run. These controls
        // must stay silent.
        for s in [
            "x1RMS", "1xRMS", "1e3RMS", "x1boldX", "1xboldX", "12x1RMS", "1.5xRMS", "1.xRMS",
        ] {
            assert_eq!(commands(s), vec![], "{s:?}");
        }
    }

    #[test]
    fn decimal_rule_is_the_native_dot_plus_digit_rule() {
        // `.` + digit extends the Number token; a dot without a following
        // digit is a Symbol and the next alpha is still a token start.
        assert_eq!(commands("1.5RMS"), vec![("RM", 3, 5)]);
        assert_eq!(commands("1.RMS"), vec![("RM", 2, 4)]);
        assert_eq!(commands("1..RMS"), vec![("RM", 3, 5)]);
        assert_eq!(commands("2.5.6RMS"), vec![("RM", 5, 7)]);
        // `x2.5RMS`: the run is `x2`, then `.`, then Number 5, then `RMS`.
        assert_eq!(commands("x2.5RMS"), vec![("RM", 4, 6)]);
    }

    #[test]
    fn glue_keyword_bound_covers_the_allowlist() {
        let longest = GLUE_SAFE
            .iter()
            .map(|word| word.chars().count())
            .max()
            .unwrap_or(0);
        assert_eq!(longest, MAX_GLUE_SAFE_CHARS);
        // Every supported glue-safe keyword must still expose a following font
        // command. This is the non-vacuity guard for the exact length bound:
        // an allowlisted keyword longer than the bound would silently drop a
        // supported warning.
        for word in GLUE_SAFE {
            let script = format!("{word}RMS");
            let found = scan(&script);
            let expected_offset = word.chars().count();
            assert!(
                found
                    .iter()
                    .any(|item| item.command == "RM" && item.offset == expected_offset),
                "{word:?} lost its RM warning: {found:?}"
            );
        }
    }

    #[test]
    fn long_alpha_run_work_is_bounded_not_quadratic() {
        // This is the shape that made the previous glue search O(run²): one
        // long identifier that matches no keyword. The scanner must examine a
        // constant-size prefix per candidate position, not every prefix length.
        for &n in &[8_192usize, 16_384, 32_768] {
            let script = "z".repeat(n);
            super::work_counter::reset();
            let found = scan(&script);
            let checks = super::work_counter::get();
            assert!(found.is_empty());
            assert!(checks > 0, "the work counter must observe real work");
            // The run itself is scanned once (n comparisons), and the glue
            // search is bounded by 13 candidate lengths (2..=14) x 39 entries. It must
            // not grow with the run length beyond that linear term.
            assert!(
                checks <= n as u64 + (MAX_GLUE_SAFE_CHARS as u64) * 39 * 2,
                "n={n}: {checks} comparisons exceeds the bounded search"
            );
            // The old unbounded prefix walk would have compared at least
            // n*(n-1)/2 scalars for the same input. For the smallest n here
            // that is already > 33 million comparisons, more than an order of
            // magnitude above the bounded count.
            let old_prefix_comparisons = (n as u64) * (n as u64 - 1) / 2;
            assert!(old_prefix_comparisons > 1_000_000);
            assert!(checks * 10 < old_prefix_comparisons);
        }
    }

    #[test]
    fn near_command_runs_scale_linearly() {
        // Repeated real allowlisted keywords exercise the split loop, so the
        // total work grows with the number of tokens rather than staying
        // constant. Doubling the input must not more than double the work
        // (plus a small fixed allowance).
        let mut previous = 0u64;
        for &repeats in &[256usize, 512, 1_024] {
            let script = "overline".repeat(repeats);
            super::work_counter::reset();
            let found = scan(&script);
            let checks = super::work_counter::get();
            assert!(found.is_empty());
            assert!(checks > 0);
            if previous > 0 {
                assert!(
                    checks <= previous * 5 / 2 + 64,
                    "repeats={repeats}: {checks} after {previous} is superlinear"
                );
            }
            previous = checks;
        }
        assert!(previous > 0);
    }

    #[test]
    fn long_digit_run_is_linear_and_keeps_the_later_command() {
        let n = 10_000usize;
        let mut script = "9".repeat(n);
        script.push_str("RMS");
        super::work_counter::reset();
        let found = scan(&script);
        let checks = super::work_counter::get();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].command, "RM");
        assert_eq!(found[0].offset, n);
        // Digits are consumed by the native number token, not by the glue
        // search; the count is linear in n with a small constant.
        assert!(checks <= 4 * n as u64, "n={n}: {checks} checks");
    }

    #[test]
    fn long_near_command_prefix_does_not_hide_a_supported_warning() {
        // A long non-matching identifier followed by a fresh token start must
        // still report the warning after it. The bound is on the prefix scan,
        // not on the script position.
        let n = 20_000usize;
        let script = format!("{} RMS", "z".repeat(n));
        let found = scan(&script);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].command, "RM");
        assert_eq!(found[0].offset, n + 1);
    }

    #[test]
    fn scan_stops_at_the_bounded_prefix() {
        let mut script = "x".repeat(MAX_SCAN_CHARS);
        script.push_str("RMS");
        // The first warning lies past the scan cap, so the predicate is
        // deliberately silent rather than allocating for a hostile script.
        super::work_counter::reset();
        assert!(scan(&script).is_empty());
        let checks = super::work_counter::get();
        assert!(checks < 4 * MAX_SCAN_CHARS as u64);
        assert!(diagnostics(&script).is_empty());
        // A warning inside the prefix still reports that the scan was cut.
        let mut inside = String::from("RMS");
        inside.push_str(&"x".repeat(MAX_SCAN_CHARS));
        let d = diagnostics(&inside);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].detail.as_ref().unwrap()["scanTruncated"], true);
    }

    #[test]
    fn diagnostic_bounds_occurrences_and_never_echoes_the_script() {
        let script = "RMS ".repeat(20);
        let d = diagnostics(&script);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code, Code::EquationFontPrefixAmbiguous);
        assert_eq!(d[0].severity, hae_diag::Severity::Warning);
        assert_eq!(
            d[0].reason.as_deref(),
            Some("equation_font_prefix_ambiguous")
        );
        let detail = d[0].detail.as_ref().unwrap();
        assert_eq!(detail["occurrenceCount"], 20);
        assert_eq!(
            detail["occurrences"].as_array().unwrap().len(),
            MAX_OCCURRENCES
        );
        assert_eq!(detail["occurrencesTruncated"], true);
        assert!(d[0].message.len() < 700, "{}", d[0].message);
        let json = serde_json::to_string(&d[0]).unwrap();
        assert!(
            !json.contains(script.as_str()),
            "the whole script must not be echoed"
        );
        assert!(json.len() < 8192, "bounded diagnostic JSON: {}", json.len());
    }

    #[test]
    fn long_remainder_is_truncated_and_escaped() {
        let mut script = String::from("RMS");
        script.push_str(&"a".repeat(200));
        let d = diagnostics(&script);
        let detail = d[0].detail.as_ref().unwrap();
        let occ = &detail["occurrences"][0];
        assert_eq!(
            occ["remainder"].as_str().unwrap().chars().count(),
            MAX_SNIPPET_CHARS
        );
        assert_eq!(occ["remainderTruncated"], true);
    }
}
