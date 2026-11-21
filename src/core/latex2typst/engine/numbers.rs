//! Integer registers, LaTeX counters and number-based conditionals.
//!
//! Commands here read TeX `<number>`s, which may come from macros, so they
//! scan through a [`Source`] that can push expanded tokens back in front of
//! the input. Whatever is left pushed back is handed to the caller, which
//! splices it into its own stream.

use super::engine::{Engine, MacroDef};
use super::registers::{clamp, counter_register, format_counter};
use super::token::{TexToken, TokenList};
use super::utils::PeekTokens;
use super::EngineWarning;

/// Token input with push-back, wrapping the expansion loop's iterator.
struct Source<'a> {
    iter: &'a mut dyn PeekTokens,
    /// Pushed-back tokens, the next one last.
    back: Vec<TexToken>,
    /// Whether `@` is a letter (`\makeatletter`), so it joins control sequence names.
    at_is_letter: bool,
    /// Expansion depth of the command reading from here.
    depth: usize,
    /// Tokens taken from `iter`, so that the input can be given back unread.
    taken: Vec<TexToken>,
}

impl<'a> Source<'a> {
    fn new(iter: &'a mut dyn PeekTokens, at_is_letter: bool, depth: usize) -> Self {
        Source {
            iter,
            back: Vec::new(),
            at_is_letter,
            depth,
            taken: Vec::new(),
        }
    }

    /// Name of the next control sequence; with `@` a letter, a following `@`
    /// and the letters after it join the name, as in `\my@count`.
    fn peek_cs(&mut self) -> Option<String> {
        let Some(TexToken::ControlSeq(name)) = self.peek().cloned() else {
            return None;
        };
        if !self.at_is_letter {
            return Some(name);
        }
        self.next();
        let mut name = name;
        if self.peek() == Some(&TexToken::Char('@')) {
            while let Some(&TexToken::Char(c)) = self.peek() {
                if c != '@' && !c.is_ascii_alphabetic() {
                    break;
                }
                name.push(c);
                self.next();
            }
        }
        self.back.push(TexToken::ControlSeq(name.clone()));
        Some(name)
    }

    fn push_front(&mut self, tokens: Vec<TexToken>) {
        self.back.extend(tokens.into_iter().rev());
    }

    /// Read a braced group or single token, returning its content and the raw tokens consumed.
    fn read_raw_argument(&mut self) -> (Vec<TexToken>, Vec<TexToken>) {
        let mut raw = Vec::new();
        while matches!(self.peek(), Some(TexToken::Space | TexToken::Comment(_))) {
            raw.extend(self.next());
        }
        let mut content = Vec::new();
        match self.next() {
            Some(TexToken::BeginGroup) => {
                raw.push(TexToken::BeginGroup);
                let mut level = 1;
                for token in self.by_ref() {
                    raw.push(token.clone());
                    match token {
                        TexToken::BeginGroup => level += 1,
                        TexToken::EndGroup => {
                            level -= 1;
                            if level == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    content.push(token);
                }
            }
            Some(token) => {
                raw.push(token.clone());
                content.push(token);
            }
            None => {}
        }
        (content, raw)
    }

    /// Read an optional `[...]` argument; if none follows, nothing is consumed.
    fn read_optional_argument(&mut self) -> Option<Vec<TexToken>> {
        let mut raw = Vec::new();
        while matches!(self.peek(), Some(TexToken::Space | TexToken::Comment(_))) {
            raw.extend(self.next());
        }
        if self.peek() == Some(&TexToken::Char('[')) {
            raw.extend(self.next());
            let mut content = Vec::new();
            let mut level = 0usize;
            for token in self.by_ref() {
                raw.push(token.clone());
                match token {
                    TexToken::Char(']') if level == 0 => return Some(content),
                    TexToken::BeginGroup => level += 1,
                    TexToken::EndGroup if level == 0 => break,
                    TexToken::EndGroup => level -= 1,
                    _ => {}
                }
                content.push(token);
            }
        }
        self.push_front(raw);
        None
    }

    /// Pushed-back tokens that were not consumed, in stream order.
    fn into_pending(self) -> Vec<TexToken> {
        let mut pending = self.back;
        pending.reverse();
        pending
    }

    /// The tokens taken from the input, as they were before any expansion.
    fn into_taken(self) -> Vec<TexToken> {
        self.taken
    }
}

impl Iterator for Source<'_> {
    type Item = TexToken;

    fn next(&mut self) -> Option<TexToken> {
        if let Some(token) = self.back.pop() {
            return Some(token);
        }
        let token = self.iter.next()?;
        self.taken.push(token.clone());
        Some(token)
    }
}

impl PeekTokens for Source<'_> {
    fn peek(&mut self) -> Option<&TexToken> {
        if self.back.is_empty() {
            self.iter.peek()
        } else {
            self.back.last()
        }
    }
}

/// Plain-text name of a counter argument such as `{section}`.
fn counter_name(content: &[TexToken]) -> Option<String> {
    let mut name = String::new();
    for token in content {
        match token {
            TexToken::Char(c) => name.push(*c),
            TexToken::Space => name.push(' '),
            _ => return None,
        }
    }
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Commands that expand to the text of a number.
fn is_value_command(name: &str) -> bool {
    matches!(
        name,
        "the" | "number" | "arabic" | "roman" | "Roman" | "alph"
    )
}

/// Commands handled by [`Engine::handle_count_command`] that expand rather than assign.
pub(super) fn is_expandable_count_command(name: &str) -> bool {
    is_value_command(name) || matches!(name, "ifnum" | "ifcase")
}

fn digits(value: i32) -> Vec<TexToken> {
    value.to_string().chars().map(TexToken::Char).collect()
}

/// `a / b` rounded to the nearest integer, halves away from zero (`\numexpr` division).
fn div_round(a: i64, b: i64) -> Option<i64> {
    let quotient = a.checked_div(b)?;
    let remainder = a % b;
    if 2 * remainder.abs() >= b.abs() {
        Some(quotient + a.signum() * b.signum())
    } else {
        Some(quotient)
    }
}

impl Engine {
    /// Whether `\global` applies to `name` as a register assignment.
    pub(super) fn is_register_assignment(&self, name: &str) -> bool {
        !self.context.expand_only
            && !self.state.db.is_defined(name)
            && (matches!(name, "advance" | "value") || self.state.db.registers().is_register(name))
    }

    /// Handle register, counter and number-conditional commands.
    ///
    /// Returns the output tokens and the pushed-back tokens the caller must put
    /// in front of `iter`. If `name` is not such a command, or is `\the`,
    /// `\advance` or a value command not applied to a value known here, returns
    /// `Err` with the tokens taken from `iter`, which the caller must put back
    /// unchanged. A failed attempt adds nothing to the token count, the
    /// warnings or the open branches.
    pub(super) fn handle_count_command(
        &mut self,
        name: &str,
        iter: &mut dyn PeekTokens,
        global: bool,
        depth: usize,
    ) -> Result<(Vec<TexToken>, Vec<TexToken>), Vec<TexToken>> {
        let saved = (
            self.context.current_token_count,
            self.context.structured_warnings.len(),
            self.context.open_branches,
        );
        let result = self.run_count_command(name, iter, global, depth);
        if result.is_err() {
            self.context.current_token_count = saved.0;
            self.context.structured_warnings.truncate(saved.1);
            self.context.open_branches = saved.2;
        }
        result
    }

    fn run_count_command(
        &mut self,
        name: &str,
        iter: &mut dyn PeekTokens,
        global: bool,
        depth: usize,
    ) -> Result<(Vec<TexToken>, Vec<TexToken>), Vec<TexToken>> {
        if depth > self.config.max_depth {
            return Err(Vec::new());
        }
        let changes_state = matches!(
            name,
            "newcount"
                | "advance"
                | "begingroup"
                | "endgroup"
                | "bgroup"
                | "egroup"
                | "newcounter"
                | "setcounter"
                | "addtocounter"
                | "stepcounter"
                | "value"
        ) || self.state.db.registers().is_register(name);
        if changes_state && self.context.expand_only {
            // Kept for the pass that runs the expanded tokens
            return Ok((vec![TexToken::ControlSeq(name.to_string())], Vec::new()));
        }
        let mut src = Source::new(iter, self.state.at_is_letter, depth);
        let mut budget = self.config.max_depth;
        let output = match name {
            "newcount" => {
                let Some(register) = src.peek_cs() else {
                    return Err(src.into_taken());
                };
                src.next();
                // The name becomes a register even if it was a macro
                self.state.db.undefine_everywhere(&register);
                self.state.db.registers_mut().declare(&register);
                Vec::new()
            }
            "begingroup" | "endgroup" | "bgroup" | "egroup" => {
                if matches!(name, "begingroup" | "bgroup") {
                    self.state.db.push_scope();
                } else {
                    self.state.db.pop_scope();
                }
                vec![TexToken::ControlSeq(name.to_string())]
            }
            "advance" => {
                if !self.advance(&mut src, global, &mut budget) {
                    return Err(src.into_taken());
                }
                Vec::new()
            }
            "ifnum" | "ifcase" => {
                self.number_conditional(name, &mut src, &mut budget);
                Vec::new()
            }
            "newcounter" | "setcounter" | "addtocounter" | "stepcounter" => {
                self.counter_command(name, &mut src, &mut budget)
            }
            _ if is_value_command(name) => match self.value_text(name, &mut src, &mut budget) {
                Some(text) => text,
                None => return Err(src.into_taken()),
            },
            "value" => {
                let Ok(register) = self.value_register(&mut src) else {
                    return Err(src.into_taken());
                };
                self.assign(&register, &mut src, global, &mut budget);
                Vec::new()
            }
            _ if self.state.db.registers().is_register(name) => {
                self.assign(name, &mut src, global, &mut budget);
                Vec::new()
            }
            _ => return Err(src.into_taken()),
        };
        Ok((output, src.into_pending()))
    }

    /// `<register> [=] <number>`, after the register.
    fn assign(&mut self, register: &str, src: &mut Source, global: bool, budget: &mut usize) {
        src.skip_spaces();
        if src.peek() == Some(&TexToken::Char('=')) {
            src.next();
        }
        let value = self.scan_number(src, budget);
        self.state.db.registers_mut().set(register, value, global);
    }

    /// The register of the declared counter named by the argument of `\value`,
    /// or the raw argument read.
    fn value_register(&mut self, src: &mut Source) -> Result<String, Vec<TexToken>> {
        let (content, raw) = src.read_raw_argument();
        self.counter_arg(content, src.depth)
            .map(|counter| counter_register(&counter))
            .filter(|register| self.state.db.registers().is_register(register))
            .ok_or(raw)
    }

    /// The counter name in a counter argument, expanded as LaTeX expands it.
    fn counter_arg(&mut self, content: Vec<TexToken>, depth: usize) -> Option<String> {
        let name = self.expand_only(TokenList::from_vec(content), depth + 1);
        counter_name(name.as_slice())
    }

    /// `\advance <register> [by] <number>`, where `\value{counter}` is a
    /// register; returns false if no register follows.
    fn advance(&mut self, src: &mut Source, global: bool, budget: &mut usize) -> bool {
        self.skip_spaces_expanding(src, budget);
        let register = match src.peek_cs() {
            Some(name) if self.state.db.registers().is_register(&name) => {
                src.next();
                name
            }
            Some(name) if name == "value" => {
                src.next();
                match self.value_register(src) {
                    Ok(register) => register,
                    Err(_) => return false,
                }
            }
            _ => return false,
        };
        self.skip_keyword_by(src, budget);
        let operand = i64::from(self.scan_number(src, budget));
        let current = i64::from(self.state.db.registers().get(&register).unwrap_or(0));
        self.state
            .db
            .registers_mut()
            .set(&register, clamp(current + operand), global);
        true
    }

    /// Skip the optional `by` keyword of `\advance`.
    fn skip_keyword_by(&mut self, src: &mut Source, budget: &mut usize) {
        self.skip_spaces_expanding(src, budget);
        if !matches!(src.peek(), Some(TexToken::Char('b' | 'B'))) {
            return;
        }
        let b = src.next();
        if matches!(src.peek(), Some(TexToken::Char('y' | 'Y'))) {
            src.next();
        } else {
            src.push_front(b.into_iter().collect());
        }
    }

    /// `\ifnum` and `\ifcase`: put only the selected branch back
    /// in front of the input.
    fn number_conditional(&mut self, name: &str, src: &mut Source, budget: &mut usize) {
        // A `\fi` met while the test is read belongs to this conditional or to
        // one opened inside the test, not to a branch selected earlier
        let outer_branches = std::mem::take(&mut self.context.open_branches);
        let value = self.scan_number(src, budget);
        let selected = match name {
            "ifnum" => {
                self.skip_spaces_expanding(src, budget);
                let relation = match src.peek() {
                    Some(TexToken::Char(c @ ('<' | '=' | '>'))) => Some(*c),
                    _ => None,
                };
                let holds = match relation {
                    Some(relation) => {
                        src.next();
                        let other = self.scan_number(src, budget);
                        match relation {
                            '<' => value < other,
                            '=' => value == other,
                            _ => value > other,
                        }
                    }
                    None => false,
                };
                usize::from(!holds)
            }
            _ => usize::try_from(value).unwrap_or(usize::MAX),
        };
        // A conditional opened while the test was read is still open: it is
        // nested in this one, so its `\fi`s come before this one's `\else`,
        // and it is skipped along with a branch that is not selected
        let opened = std::mem::replace(&mut self.context.open_branches, outer_branches);
        let (mut branches, else_branch) = self.split_conditional(src, name == "ifcase", opened);
        if selected == 0 {
            self.context.open_branches += opened;
        }
        let branch = if name == "ifcase" {
            (selected < branches.len())
                .then(|| branches.swap_remove(selected))
                .or(else_branch)
        } else if selected == 0 {
            branches.into_iter().next()
        } else {
            else_branch
        };
        let tokens = self.close_branch(branch);
        src.push_front(tokens);
    }

    /// LaTeX counter commands; those naming an undeclared counter pass through.
    fn counter_command(
        &mut self,
        name: &str,
        src: &mut Source,
        budget: &mut usize,
    ) -> Vec<TexToken> {
        let (content, raw) = src.read_raw_argument();
        let counter = self.counter_arg(content, src.depth);
        let declared = counter
            .as_deref()
            .and_then(|c| self.state.db.registers().counter(c));
        match (name, counter, declared) {
            ("newcounter", Some(counter), _) => {
                if self.state.db.registers_mut().new_counter(&counter) {
                    let mut body = vec![TexToken::ControlSeq("arabic".to_string())];
                    body.push(TexToken::BeginGroup);
                    body.extend(counter.chars().map(TexToken::Char));
                    body.push(TexToken::EndGroup);
                    self.state.db.define_global(
                        format!("the{}", counter),
                        MacroDef::new(0, TokenList::from_vec(body)),
                    );
                }
                // `[parent]`: stepping the parent resets the counter; LaTeX
                // reports an undeclared parent and ignores it
                let parent = src
                    .read_optional_argument()
                    .and_then(|p| self.counter_arg(p, src.depth));
                if let Some(parent) = parent {
                    if self.state.db.registers().counter(&parent).is_some() {
                        self.state.db.registers_mut().add_reset(&counter, &parent);
                    }
                }
                Vec::new()
            }
            ("setcounter" | "addtocounter", Some(counter), Some(current)) => {
                let (content, _) = src.read_raw_argument();
                let mut tokens = content.into_iter().peekable();
                let mut value_src = Source::new(&mut tokens, self.state.at_is_letter, src.depth);
                let value = self.scan_number(&mut value_src, budget);
                let value = if name == "setcounter" {
                    value
                } else {
                    clamp(i64::from(current) + i64::from(value))
                };
                self.state.db.registers_mut().set_counter(&counter, value);
                Vec::new()
            }
            ("stepcounter", Some(counter), Some(_)) => {
                self.state.db.registers_mut().step_counter(&counter);
                Vec::new()
            }
            _ => {
                src.push_front(raw);
                vec![TexToken::ControlSeq(name.to_string())]
            }
        }
    }

    /// Text of `\the`, `\number` or a counter format such as `\roman{c}`.
    ///
    /// Returns `None` if the operand is not something whose value is known.
    fn value_text(
        &mut self,
        name: &str,
        src: &mut Source,
        budget: &mut usize,
    ) -> Option<Vec<TexToken>> {
        match name {
            "the" => loop {
                if let Some(value) = self.scan_internal(src, budget, false) {
                    break Some(digits(value));
                }
                if !self.expand_in_number(src, budget) {
                    break None;
                }
            },
            "number" => self.scan_number_opt(src, budget).map(digits),
            _ => {
                let (content, raw) = src.read_raw_argument();
                let value = self
                    .counter_arg(content, src.depth)
                    .and_then(|c| self.state.db.registers().counter(&c))
                    .and_then(|value| format_counter(name, value));
                if value.is_none() {
                    src.push_front(raw);
                }
                value.map(|text| text.chars().map(TexToken::Char).collect())
            }
        }
    }

    /// Read a register, `\value{counter}` or `\numexpr`, if one comes next.
    ///
    /// `\value` of an undeclared counter is 0 when `lenient`, otherwise it is left unread.
    fn scan_internal(
        &mut self,
        src: &mut Source,
        budget: &mut usize,
        lenient: bool,
    ) -> Option<i32> {
        let name = src.peek_cs()?;
        if self.state.db.is_defined(&name) {
            return None;
        }
        match name.as_str() {
            "value" => {
                let cs = src.next();
                match self.value_register(src) {
                    Ok(register) => self.state.db.registers().get(&register),
                    Err(_) if lenient => Some(0),
                    Err(raw) => {
                        src.push_front(cs.into_iter().chain(raw).collect());
                        None
                    }
                }
            }
            "numexpr" => {
                src.next();
                let value = self.scan_expr(src, budget);
                self.skip_spaces_expanding(src, budget);
                if src.peek_cs().as_deref() == Some("relax") {
                    src.next();
                }
                Some(value)
            }
            _ => {
                let value = self.state.db.registers().get(&name)?;
                src.next();
                Some(value)
            }
        }
    }

    /// Scan a TeX `<number>`, expanding macros on the way; a missing number is 0.
    fn scan_number(&mut self, src: &mut Source, budget: &mut usize) -> i32 {
        self.scan_number_opt(src, budget).unwrap_or(0)
    }

    /// Scan a TeX `<number>`, or `None` if none follows the optional signs.
    ///
    /// Besides decimal digits, a constant may be octal (`'17`), hexadecimal
    /// (`"1F`) or a character code (`` `a `` or `` `\a ``). Digits end at the
    /// first non-digit, and one space after the constant is consumed.
    fn scan_number_opt(&mut self, src: &mut Source, budget: &mut usize) -> Option<i32> {
        let mut negative = false;
        let magnitude = loop {
            src.skip_spaces();
            match src.peek() {
                Some(TexToken::Char('-')) => negative = !negative,
                Some(TexToken::Char('+')) => {}
                Some(TexToken::Char(c)) if c.is_ascii_digit() => {
                    break self.scan_digits(src, budget, 10)
                }
                Some(TexToken::Char(c @ ('\'' | '"'))) => {
                    let radix = if *c == '\'' { 8 } else { 16 };
                    src.next();
                    break self.scan_digits(src, budget, radix);
                }
                Some(TexToken::Char('`')) => {
                    src.next();
                    let code = self.scan_char_code(src);
                    self.skip_optional_space(src, budget);
                    break i64::from(code);
                }
                _ => {
                    if let Some(value) = self.scan_internal(src, budget, true) {
                        break i64::from(value);
                    }
                    if !self.expand_in_number(src, budget) {
                        return None;
                    }
                    continue;
                }
            }
            src.next();
        };
        Some(clamp(if negative { -magnitude } else { magnitude }))
    }

    /// Digits in `radix` (8, 10 or 16; hexadecimal letters are uppercase).
    fn scan_digits(&mut self, src: &mut Source, budget: &mut usize, radix: u32) -> i64 {
        let mut value: i64 = 0;
        let mut vacuous = true;
        loop {
            match src.peek() {
                Some(TexToken::Char(c)) if c.is_digit(radix) && !c.is_ascii_lowercase() => {
                    let digit = i64::from(c.to_digit(radix).unwrap_or(0));
                    value = (value * i64::from(radix) + digit).min(i64::from(i32::MAX));
                    vacuous = false;
                    src.next();
                }
                // A missing number leaves the token after it, even a space
                Some(TexToken::Space) => {
                    if !vacuous {
                        src.next();
                    }
                    break;
                }
                // A comment removes the rest of its line, newline included, and
                // the next line's indentation; the digits go on after it.
                Some(TexToken::Comment(_)) => {
                    src.next();
                    if src.peek() == Some(&TexToken::Space) {
                        src.next();
                    }
                }
                _ => {
                    if !self.expand_in_number(src, budget) {
                        break;
                    }
                }
            }
        }
        value
    }

    /// Character code of the token after `` ` ``, read without expansion.
    ///
    /// A control sequence counts by its one-character name; any other is put
    /// back and gives `"0`, as TeX recovers from an improper constant.
    fn scan_char_code(&mut self, src: &mut Source) -> u32 {
        src.peek_cs();
        let c = match src.next() {
            Some(TexToken::Char(c) | TexToken::ActiveChar(c)) => c,
            Some(TexToken::Space) => ' ',
            Some(TexToken::BeginGroup) => '{',
            Some(TexToken::EndGroup) => '}',
            Some(TexToken::MathShift) => '$',
            Some(TexToken::AlignTab) => '&',
            Some(TexToken::Superscript) => '^',
            Some(TexToken::Subscript) => '_',
            Some(TexToken::ControlSeq(name)) if name.chars().count() == 1 => {
                name.chars().next().unwrap_or('0')
            }
            other => {
                src.push_front(other.into_iter().collect());
                '0'
            }
        };
        u32::from(c)
    }

    /// Consume one space, expanding macros to find it.
    fn skip_optional_space(&mut self, src: &mut Source, budget: &mut usize) {
        loop {
            match src.peek() {
                Some(TexToken::Space) => {
                    src.next();
                    return;
                }
                Some(TexToken::Comment(_)) => {
                    src.next();
                }
                _ => {
                    if !self.expand_in_number(src, budget) {
                        return;
                    }
                }
            }
        }
    }

    /// Expand the next token once, as `\expandafter` would.
    ///
    /// Returns false (consuming nothing) if it is not expandable or the
    /// expansion budget is spent. `\else` and `\or` belong to a conditional
    /// whose test is being read, and so does `\fi` unless it closes a branch
    /// selected earlier, so they end the number.
    fn expand_in_number(&mut self, src: &mut Source, budget: &mut usize) -> bool {
        let Some(name) = src.peek_cs() else {
            return false;
        };
        let def = self.state.db.get(&name).cloned();
        let ends_number = def.is_none()
            && match name.as_str() {
                "else" | "or" => true,
                "fi" => self.context.open_branches == 0,
                _ => false,
            };
        if ends_number || *budget == 0 || self.context.current_token_count >= self.config.max_tokens
        {
            return false;
        }
        self.context.current_token_count += 1;
        *budget -= 1;
        let spent = *budget == 0;
        let token = src.next();
        let expansion = match (def, token) {
            (Some(def), _) => match self.parse_arguments(src, &def) {
                Ok(args) => {
                    let body = self.substitute_args(&def.body, &args).into_inner();
                    self.context.current_token_count += body.len();
                    Some(body)
                }
                Err((_, consumed)) => {
                    src.push_front(consumed);
                    None
                }
            },
            // Number conditionals and value commands share this number's budget
            (None, _) if matches!(name.as_str(), "ifnum" | "ifcase") => {
                self.number_conditional(&name, src, budget);
                Some(Vec::new())
            }
            (None, _) if is_value_command(&name) => self.value_text(&name, src, budget),
            (None, token) => {
                let depth = src.depth + 1;
                token
                    .and_then(|token| self.expand_token_once(token, src, depth))
                    .map(TokenList::into_inner)
            }
        };
        match expansion {
            Some(tokens) => {
                if spent {
                    self.push_warning(EngineWarning::DepthExceeded {
                        max_depth: self.config.max_depth,
                    });
                }
                src.push_front(tokens);
                true
            }
            None => {
                self.context.current_token_count -= 1;
                *budget += 1;
                src.push_front(vec![TexToken::ControlSeq(name)]);
                false
            }
        }
    }

    fn skip_spaces_expanding(&mut self, src: &mut Source, budget: &mut usize) {
        loop {
            src.skip_spaces();
            if !self.expand_in_number(src, budget) {
                break;
            }
        }
    }

    /// `\numexpr` sum: terms joined by `+` and `-`, ending at the first other token.
    fn scan_expr(&mut self, src: &mut Source, budget: &mut usize) -> i32 {
        let mut value = self.scan_term(src, budget);
        loop {
            self.skip_spaces_expanding(src, budget);
            let sign = match src.peek() {
                Some(TexToken::Char('+')) => 1,
                Some(TexToken::Char('-')) => -1,
                _ => return value,
            };
            src.next();
            let term = self.scan_term(src, budget);
            value = clamp(i64::from(value) + sign * i64::from(term));
        }
    }

    /// `\numexpr` product: factors joined by `*` and `/`.
    ///
    /// The product stays wide until the term ends, so `a*b/c` is exact.
    fn scan_term(&mut self, src: &mut Source, budget: &mut usize) -> i32 {
        let mut value = i64::from(self.scan_factor(src, budget));
        loop {
            self.skip_spaces_expanding(src, budget);
            let op = match src.peek() {
                Some(TexToken::Char(op @ ('*' | '/'))) => *op,
                _ => return clamp(value),
            };
            src.next();
            let factor = i64::from(self.scan_factor(src, budget));
            value = if op == '*' {
                value.saturating_mul(factor)
            } else {
                // Division by zero yields 0.
                div_round(value, factor).unwrap_or(0)
            };
        }
    }

    /// `\numexpr` factor: an optionally negated number or parenthesized sum.
    fn scan_factor(&mut self, src: &mut Source, budget: &mut usize) -> i32 {
        let mut negative = false;
        loop {
            self.skip_spaces_expanding(src, budget);
            match src.peek() {
                Some(TexToken::Char('-')) => negative = !negative,
                Some(TexToken::Char('+')) => {}
                _ => break,
            }
            src.next();
        }
        let value = if src.peek() == Some(&TexToken::Char('(')) && *budget > 0 {
            *budget -= 1;
            src.next();
            let value = self.scan_expr(src, budget);
            self.skip_spaces_expanding(src, budget);
            if src.peek() == Some(&TexToken::Char(')')) {
                src.next();
            }
            value
        } else {
            self.scan_number(src, budget)
        };
        if negative {
            -value
        } else {
            value
        }
    }
}
