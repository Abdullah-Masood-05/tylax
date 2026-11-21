//! Integer registers (`\newcount`) and LaTeX counters (`\newcounter`).

use std::collections::{HashMap, HashSet};

/// Largest magnitude of a TeX integer; arithmetic saturates at this bound.
const MAX_COUNT: i64 = i32::MAX as i64;

/// Clamp a wide intermediate result into TeX's integer range.
pub(super) fn clamp(value: i64) -> i32 {
    value.clamp(-MAX_COUNT, MAX_COUNT) as i32
}

/// The register holding a LaTeX counter, named `c@<counter>` as in LaTeX.
pub(super) fn counter_register(counter: &str) -> String {
    format!("c@{}", counter)
}

/// Register and counter storage.
///
/// Registers follow the macro scope stack so local assignments are undone at
/// the end of a group. A counter is a register (see [`counter_register`])
/// that the LaTeX counter commands assign globally.
#[derive(Debug, Clone)]
pub(super) struct Registers {
    scopes: Vec<HashMap<String, i32>>,
    /// Counters reset when the keyed counter is stepped (`\newcounter{child}[parent]`).
    children: HashMap<String, Vec<String>>,
}

impl Default for Registers {
    fn default() -> Self {
        Registers {
            scopes: vec![HashMap::new()],
            children: HashMap::new(),
        }
    }
}

impl Registers {
    pub(super) fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    pub(super) fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    /// Declare a register holding 0 everywhere; redeclaring starts it again at 0.
    pub(super) fn declare(&mut self, name: &str) {
        self.set(name, 0, true);
    }

    pub(super) fn is_register(&self, name: &str) -> bool {
        self.scopes.first().is_some_and(|g| g.contains_key(name))
    }

    pub(super) fn get(&self, name: &str) -> Option<i32> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }

    /// Assign a register in the current scope, or globally (dropping local shadows).
    pub(super) fn set(&mut self, name: &str, value: i32, global: bool) {
        if global {
            if let Some((first, rest)) = self.scopes.split_first_mut() {
                for scope in rest {
                    scope.remove(name);
                }
                first.insert(name.to_string(), value);
            }
        } else if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), value);
        }
    }

    /// Declare a counter; returns false if it already exists (its state is kept).
    pub(super) fn new_counter(&mut self, name: &str) -> bool {
        let register = counter_register(name);
        if self.is_register(&register) {
            return false;
        }
        self.declare(&register);
        true
    }

    pub(super) fn counter(&self, name: &str) -> Option<i32> {
        self.get(&counter_register(name))
    }

    /// Assign a counter globally, as the LaTeX counter commands do.
    pub(super) fn set_counter(&mut self, name: &str, value: i32) {
        let register = counter_register(name);
        if self.is_register(&register) {
            self.set(&register, value, true);
        }
    }

    /// Make stepping `parent` reset `child`.
    pub(super) fn add_reset(&mut self, child: &str, parent: &str) {
        let children = self.children.entry(parent.to_string()).or_default();
        if !children.iter().any(|c| c == child) {
            children.push(child.to_string());
        }
    }

    /// Add one to a counter and reset the counters within it, recursively, to 0.
    pub(super) fn step_counter(&mut self, name: &str) {
        let Some(value) = self.counter(name) else {
            return;
        };
        self.set_counter(name, clamp(i64::from(value) + 1));
        // A counter met again, as in a reset cycle, is not reset twice
        let mut seen = HashSet::from([name.to_string()]);
        let mut pending = vec![name.to_string()];
        while let Some(parent) = pending.pop() {
            for child in self.children.get(&parent).cloned().into_iter().flatten() {
                if seen.insert(child.clone()) {
                    self.set_counter(&child, 0);
                    pending.push(child);
                }
            }
        }
    }
}

/// Format a value as `\arabic`, `\roman`, `\Roman` or `\alph` would print it.
///
/// Roman numerals of non-positive values and the letter for 0 are empty. Letters
/// outside 0..=26 give `None`, so the command stays as it was.
pub(super) fn format_counter(style: &str, value: i32) -> Option<String> {
    let text = match style {
        "arabic" => value.to_string(),
        "roman" => roman(value).to_lowercase(),
        "Roman" => roman(value),
        "alph" => match u8::try_from(value) {
            Ok(0) => String::new(),
            Ok(n @ 1..=26) => char::from(b'a' + n - 1).to_string(),
            // LaTeX reports "Counter too large"; leave the command as it was
            _ => return None,
        },
        _ => return None,
    };
    Some(text)
}

fn roman(mut value: i32) -> String {
    const NUMERALS: [(i32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for (step, numeral) in NUMERALS {
        while value >= step {
            out.push_str(numeral);
            value -= step;
        }
    }
    out
}
