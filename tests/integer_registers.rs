//! Integer registers, TeX conditionals and LaTeX counters in the macro
//! expansion engine. Checks strip all whitespace from the output so the exact
//! layout is not pinned.

use tylax::core::latex2typst::engine::{expand_latex, expand_latex_with_warnings};
use tylax::latex_document_to_typst;

fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn ex(input: &str) -> String {
    squash(&expand_latex(input))
}

fn has(input: &str, needle: &str) {
    let out = ex(input);
    assert!(
        out.contains(needle),
        "expected `{}` in expansion of\n{}\n---- got (whitespace stripped) ----\n{}",
        needle,
        input,
        out
    );
}

fn doc(body: &str) -> String {
    let src = format!(
        "\\documentclass{{article}}\n\\begin{{document}}\n{}\n\\end{{document}}\n",
        body
    );
    squash(&latex_document_to_typst(&src))
}

fn keeps_and_drops(out: &str, keep: &[&str], drop: &[&str]) {
    for k in keep {
        assert!(out.contains(k), "expected `{}` in {}", k, out);
    }
    for d in drop {
        assert!(!out.contains(d), "did not expect `{}` in {}", d, out);
    }
}

// A newly declared register holds 0.
#[test]
fn newcount_register_starts_at_zero() {
    has(r"\newcount\regx V[\the\regx]", "V[0]");
}

// A register is assigned with an equals sign.
#[test]
fn assignment_with_equals_sign() {
    has(r"\newcount\regx \regx=42 V[\the\regx]", "V[42]");
}

// A register is assigned without an equals sign.
#[test]
fn assignment_with_space_form() {
    has(r"\newcount\regx \regx 17 V[\the\regx]", "V[17]");
}

// \advance with the by keyword adds to a register.
#[test]
fn advance_with_by() {
    has(
        r"\newcount\regx \regx=10 \advance\regx by 5 V[\the\regx]",
        "V[15]",
    );
}

// \advance without the by keyword adds to a register.
#[test]
fn advance_without_by() {
    has(
        r"\newcount\regx \regx=10 \advance\regx 7 V[\the\regx]",
        "V[17]",
    );
}

// An assignment inside braces is undone after the closing brace.
#[test]
fn assignment_inside_braces_is_local() {
    let out = ex(r"\newcount\regx \regx=1 {\regx=2 IN[\the\regx]} OUT[\the\regx]");
    keeps_and_drops(&out, &["IN[2]", "OUT[1]"], &[]);
}

// An assignment inside an environment is undone at its end.
#[test]
fn assignment_inside_environment_is_local() {
    has(
        r"\newcount\regx \regx=1 \begin{center}\regx=5 \end{center} OUT[\the\regx]",
        "OUT[1]",
    );
}

// A \global assignment keeps its value after the group.
#[test]
fn global_assignment_survives_group() {
    has(
        r"\newcount\regx \regx=1 {\global\regx=9 } OUT[\the\regx]",
        "OUT[9]",
    );
}

// A \global \advance keeps its value after an environment.
#[test]
fn global_advance_survives_environment() {
    has(
        r"\newcount\regx \regx=10 \begin{center}\global\advance\regx by 5 \end{center}OUT[\the\regx]",
        "OUT[15]",
    );
}

// An environment the renderer does not define (sloppypar) is still a local scope.
#[test]
fn undefined_environment_assignments_are_local() {
    let out = ex(
        r"\newcount\regx \regx=1 \begin{sloppypar}\regx=2 I[\the\regx]\end{sloppypar}O[\the\regx]",
    );
    keeps_and_drops(&out, &["I[2]", "O[1]"], &[]);
}

// Assignments in an environment's begin and end code are undone at its end.
#[test]
fn environment_begin_and_end_code_assignments_are_local() {
    let out = ex(
        r"\newcount\regx \regx=1 \newenvironment{tally}{\regx=5 }{}\newenvironment{tallyend}{}{\regx=7 }\newenvironment{tallyadv}{\advance\regx by 4 }{}\begin{tally}AIN[\the\regx]\end{tally}AOUT[\the\regx] \begin{tallyend}BIN[\the\regx]\end{tallyend}BOUT[\the\regx] \begin{tallyadv}CIN[\the\regx]\end{tallyadv}COUT[\the\regx]",
    );
    keeps_and_drops(
        &out,
        &[
            "AIN[5]", "AOUT[1]", "BIN[1]", "BOUT[1]", "CIN[5]", "COUT[1]",
        ],
        &[],
    );
}

// A macro expanding to a register is a number.
#[test]
fn number_from_macro_expanding_to_register() {
    has(
        r"\newcount\regx \regx=33 \newcommand{\curreg}{\regx}\newcount\regy \regy=\curreg V[\the\regy]",
        "V[33]",
    );
}

// \else and \or directly after the digits of a number end it.
#[test]
fn else_and_or_directly_after_number() {
    let out = ex(
        r"\newcount\regx \regx=0 V[\ifnum\regx>0\else KEEPA\fi] W[\ifnum 2>1\else DROPB\fi] X[\ifcase 2\or DROPC\or KEEPD\fi] Y[\ifcase 3\else KEEPE\fi] END",
    );
    keeps_and_drops(
        &out,
        &["KEEPA", "KEEPD", "KEEPE", "END"],
        &["DROPB", "DROPC"],
    );
}

// A conditional written right after the digits of an \ifnum test is expanded while the number
// is read; when the outer test is false, the inner conditional is skipped with the outer branch.
#[test]
fn ifnum_opened_in_test_number_skipped_when_outer_false() {
    let out = ex(
        r"\newcount\regx \newcount\regy \regy=1 \ifnum\regx>0\ifnum\regy>0 DROPA\else DROPB\fi\else KEEPC\fi",
    );
    keeps_and_drops(&out, &["KEEPC"], &["DROPA", "DROPB"]);
}

// Multiplication binds tighter than addition.
#[test]
fn numexpr_multiplication_binds_tighter() {
    has(r"V[\number\numexpr 2+3*4\relax]", "V[14]");
}

// Parentheses override precedence.
#[test]
fn numexpr_parentheses_override_precedence() {
    has(r"V[\number\numexpr (2+3)*4\relax]", "V[20]");
}

// 7/2 rounds up to 4.
#[test]
fn numexpr_division_rounds_half_up() {
    has(r"V[\number\numexpr 7/2\relax]", "V[4]");
}

// Negative halves round away from zero.
#[test]
fn numexpr_negative_half_rounds_away_from_zero() {
    let out = ex(r"V[\number\numexpr (0-7)/2\relax] W[\number\numexpr (0-5)/2\relax]");
    keeps_and_drops(&out, &["V[-4]", "W[-3]"], &[]);
}

// A true less-than keeps the first branch.
#[test]
fn ifnum_less_than_true() {
    let out = ex(r"\ifnum 3<5 KEEPALPHA\else DROPBETA\fi");
    keeps_and_drops(&out, &["KEEPALPHA"], &["DROPBETA"]);
}

// Case 1 keeps the second branch.
#[test]
fn ifcase_selects_middle_branch() {
    let out = ex(r"\ifcase 1 DROPZERO\or KEEPONE\or DROPTWO\else DROPELSE\fi");
    keeps_and_drops(&out, &["KEEPONE"], &["DROPZERO", "DROPTWO", "DROPELSE"]);
}

// An out-of-range case keeps the else branch.
#[test]
fn ifcase_falls_back_to_else() {
    let out = ex(r"\ifcase 5 DROPZERO\or DROPONE\else KEEPELSE\fi");
    keeps_and_drops(&out, &["KEEPELSE"], &["DROPZERO", "DROPONE"]);
}

// An \ifnum inside a skipped branch is skipped with its \else.
#[test]
fn nested_ifnum_inside_untaken_branch() {
    let out = ex(r"\ifnum 1>2 \ifnum 3<4 DROPA\else DROPB\fi DROPC\else KEEPD\fi");
    keeps_and_drops(&out, &["KEEPD"], &["DROPA", "DROPB", "DROPC"]);
}

// A new counter holds 0 and defines \the<name>.
#[test]
fn newcounter_starts_at_zero_and_defines_the() {
    has(r"\newcounter{qa}V[\theqa]", "V[0]");
}

// \setcounter then \addtocounter.
#[test]
fn setcounter_and_addtocounter() {
    has(
        r"\newcounter{qa}\setcounter{qa}{5}\addtocounter{qa}{3}V[\arabic{qa}]",
        "V[8]",
    );
}

// Each \stepcounter adds one.
#[test]
fn stepcounter_adds_one() {
    let out = ex(r"\newcounter{qa}\stepcounter{qa}V[\arabic{qa}]\stepcounter{qa}W[\arabic{qa}]");
    keeps_and_drops(&out, &["V[1]", "W[2]"], &[]);
}

// \setcounter inside a group is global.
#[test]
fn setcounter_inside_group_is_global() {
    has(r"\newcounter{qa}{\setcounter{qa}{6}}V[\arabic{qa}]", "V[6]");
}

// Lowercase roman numerals.
#[test]
fn roman_lowercase_values() {
    let out = ex(
        r"\newcounter{qa}\setcounter{qa}{4}V[\roman{qa}]\setcounter{qa}{9}W[\roman{qa}]\setcounter{qa}{1994}X[\roman{qa}]",
    );
    keeps_and_drops(&out, &["V[iv]", "W[ix]", "X[mcmxciv]"], &[]);
}

// Lowercase letters for 1 and 26.
#[test]
fn alph_lowercase_values() {
    let out = ex(r"\newcounter{qa}\setcounter{qa}{1}V[\alph{qa}]\setcounter{qa}{26}W[\alph{qa}]");
    keeps_and_drops(&out, &["V[a]", "W[z]"], &[]);
}

// A document body prints a register.
#[test]
fn document_mode_prints_register_value() {
    let out = doc("\\newcount\\regx \\regx=5 \\advance\\regx by 7\nTotal \\the\\regx items.");
    assert!(out.contains("Total12items"), "got {}", out);
}

// Expansion with the math flag set prints a register.
#[test]
fn math_mode_expansion_evaluates_the() {
    let out =
        squash(&expand_latex_with_warnings(r"\newcount\regx \regx=7 x+V[\the\regx]", true).output);
    assert!(out.contains("x+V[7]"), "got {}", out);
}
