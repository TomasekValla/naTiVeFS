//! Inline $formulas$ as text. The app's reader cannot put a picture inside a line of text, so an inline formula is
//! written with Unicode symbols instead (`\frac{a}{b}` -> a/b, `x^{2}` -> x², `\alpha` -> α). Only what reads
//! naturally as text is converted; anything else (environments, accents, unknown commands) returns `None` and the
//! formula is shown as its TeX source. Only symbols the common system fonts draw are used (Windows' UI fonts have no
//! ⌈ ⌉ ⟨ ⟩ ↦ ∘ ∗ ⋆ ℝ ∛, measured in the reader): \lceil x \rceil is written ceil(x), \mathbb{R} as R.

enum Tok {
    Cmd(String),
    Ch(char),
    Open,
    Close,
    Sup,
    Sub,
}

fn tokenize(tex: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut it = tex.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some(n) if n.is_ascii_alphabetic() => {
                    let mut name = String::from(n);
                    while let Some(&m) = it.peek() {
                        if !m.is_ascii_alphabetic() {
                            break;
                        }
                        name.push(m);
                        it.next();
                    }
                    out.push(Tok::Cmd(name));
                }
                Some(n) => out.push(Tok::Cmd(n.to_string())),
                None => out.push(Tok::Ch('\\')),
            },
            '{' => out.push(Tok::Open),
            '}' => out.push(Tok::Close),
            '^' => out.push(Tok::Sup),
            '_' => out.push(Tok::Sub),
            '\n' | '\t' | '\r' => out.push(Tok::Ch(' ')),
            '~' => out.push(Tok::Ch(' ')),
            _ => out.push(Tok::Ch(c)),
        }
    }
    out
}

fn symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "alpha" => "α", "beta" => "β", "gamma" => "γ", "delta" => "δ", "epsilon" | "varepsilon" => "ε", "zeta" => "ζ",
        "eta" => "η", "theta" | "vartheta" => "θ", "iota" => "ι", "kappa" => "κ", "lambda" => "λ", "mu" => "μ",
        "nu" => "ν", "xi" => "ξ", "pi" | "varpi" => "π", "rho" | "varrho" => "ρ", "sigma" | "varsigma" => "σ",
        "tau" => "τ", "upsilon" => "υ", "phi" | "varphi" => "φ", "chi" => "χ", "psi" => "ψ", "omega" => "ω",
        "Gamma" => "Γ", "Delta" => "Δ", "Theta" => "Θ", "Lambda" => "Λ", "Xi" => "Ξ", "Pi" => "Π", "Sigma" => "Σ",
        "Upsilon" => "Υ", "Phi" => "Φ", "Psi" => "Ψ", "Omega" => "Ω",
        "cdot" | "cdotp" | "centerdot" => "·", "times" => "×", "div" => "÷", "pm" => "±", "mp" => "∓", "ast" => "*",
        "le" | "leq" => "≤", "ge" | "geq" => "≥", "ne" | "neq" => "≠", "approx" => "≈", "sim" => "∼", "simeq" => "≃",
        "equiv" => "≡", "propto" => "∝", "ll" => "≪", "gg" => "≫", "lt" => "<", "gt" => ">",
        "to" | "rightarrow" => "→", "leftarrow" | "gets" => "←", "leftrightarrow" => "↔", "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐", "Leftrightarrow" | "iff" => "⇔", "mapsto" => "→", "uparrow" => "↑", "downarrow" => "↓",
        "infty" => "∞", "sum" => "∑", "prod" => "∏", "int" => "∫", "oint" => "∮", "partial" => "∂", "nabla" => "∇",
        "in" => "∈", "notin" => "∉", "ni" => "∋", "subset" => "⊂", "supset" => "⊃", "subseteq" => "⊆",
        "supseteq" => "⊇", "cup" => "∪", "cap" => "∩", "setminus" => "\\", "forall" => "∀", "exists" => "∃",
        "neg" | "lnot" => "¬", "land" | "wedge" => "∧", "lor" | "vee" => "∨", "emptyset" | "varnothing" => "∅",
        "oplus" => "⊕", "otimes" => "⊗", "circ" => "◦", "bullet" => "•", "star" => "*", "angle" => "∠",
        "perp" => "⊥", "parallel" => "∥", "mid" => "|", "prime" => "′", "degree" => "°", "ell" => "ℓ", "hbar" => "ℏ",
        "lceil" => "ceil(", "rceil" => ")", "lfloor" => "floor(", "rfloor" => ")", "langle" => "‹", "rangle" => "›",
        "vert" | "lvert" | "rvert" => "|", "Vert" | "lVert" | "rVert" => "‖",
        "ldots" | "dots" | "cdots" | "dotsc" | "dotsb" => "…",
        "{" => "{", "}" => "}", "%" => "%", "$" => "$", "_" => "_", "&" => "&", "#" => "#", "|" => "‖",
        "," | ":" | ";" | " " | ">" => " ", "!" => "", "quad" => "  ", "qquad" => "   ",
        "sin" => "sin", "cos" => "cos", "tan" => "tan", "cot" => "cot", "sec" => "sec", "csc" => "csc",
        "arcsin" => "arcsin", "arccos" => "arccos", "arctan" => "arctan", "sinh" => "sinh", "cosh" => "cosh",
        "tanh" => "tanh", "log" => "log", "ln" => "ln", "lg" => "lg", "exp" => "exp", "max" => "max", "min" => "min",
        "lim" => "lim", "sup" => "sup", "inf" => "inf", "det" => "det", "gcd" => "gcd", "arg" => "arg", "deg" => "deg",
        "dim" => "dim", "ker" => "ker", "Pr" => "Pr", "bmod" | "mod" => " mod ",
        // sizes and \left / \right: the delimiter that follows is written as it is
        "left" | "right" | "middle" | "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" | "biggl"
        | "biggr" | "Biggl" | "Biggr" | "displaystyle" | "textstyle" | "limits" | "nolimits" => "",
        _ => return None,
    })
}

const SUP: [(char, char); 17] = [
    ('0', '⁰'), ('1', '¹'), ('2', '²'), ('3', '³'), ('4', '⁴'), ('5', '⁵'), ('6', '⁶'), ('7', '⁷'), ('8', '⁸'), ('9', '⁹'),
    ('+', '⁺'), ('-', '⁻'), ('−', '⁻'), ('=', '⁼'), ('(', '⁽'), (')', '⁾'), ('n', 'ⁿ'),
];
const SUB: [(char, char); 16] = [
    ('0', '₀'), ('1', '₁'), ('2', '₂'), ('3', '₃'), ('4', '₄'), ('5', '₅'), ('6', '₆'), ('7', '₇'), ('8', '₈'), ('9', '₉'),
    ('+', '₊'), ('-', '₋'), ('−', '₋'), ('=', '₌'), ('(', '₍'), (')', '₎'),
];

/// x^{...} / x_{...}: small characters when there are such for all of them, else ^ / _ with brackets where needed,
/// the way formulas are written in plain text.
fn script(s: &str, sup: bool) -> String {
    let table: &[(char, char)] = if sup { &SUP } else { &SUB };
    let small: Option<String> = s.chars().map(|c| table.iter().find(|(a, _)| *a == c).map(|(_, b)| *b)).collect();
    match small {
        Some(t) if !t.is_empty() => t,
        // a subscript is usually a name (t_upload), a superscript an expression (e^(iπ))
        _ if sup && s.chars().count() > 1 && !s.starts_with('(') => format!("^({s})"),
        _ => format!("{}{}", if sup { '^' } else { '_' }, wrap(s)),
    }
}

/// Brackets around a part made of more than one term (the numerator of a fraction, the base of a root, ...).
fn wrap(s: &str) -> String {
    let simple = s.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | ',' | '′' | '\'') || "⁰¹²³⁴⁵⁶⁷⁸⁹ⁿ₀₁₂₃₄₅₆₇₈₉".contains(c));
    let bracketed = s.starts_with(['(', '[', '|', '‹']) && s.ends_with([')', ']', '|', '›']);
    if simple || bracketed {
        s.to_owned()
    } else {
        format!("({s})")
    }
}

struct P<'a> {
    t: &'a [Tok],
    i: usize,
    depth: usize,
}

impl P<'_> {
    /// Symbols up to the end or the closing brace.
    fn seq(&mut self) -> Option<String> {
        let mut out = String::new();
        while self.i < self.t.len() {
            if matches!(self.t[self.i], Tok::Close) {
                break;
            }
            out.push_str(&self.atom()?);
        }
        Some(out)
    }

    /// The next argument: a {group} or a single symbol.
    fn arg(&mut self) -> Option<String> {
        while matches!(self.t.get(self.i), Some(Tok::Ch(' '))) {
            self.i += 1;
        }
        match self.t.get(self.i)? {
            Tok::Open => self.atom(),
            Tok::Close | Tok::Sup | Tok::Sub => None,
            _ => self.atom(),
        }
    }

    /// Plain text of a {group} as written (\text{...}).
    fn raw_group(&mut self) -> Option<String> {
        if !matches!(self.t.get(self.i)?, Tok::Open) {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        loop {
            match self.t.get(self.i)? {
                Tok::Close => {
                    self.i += 1;
                    return Some(out);
                }
                Tok::Ch(c) => out.push(*c),
                Tok::Cmd(n) if n.chars().count() == 1 && !n.chars().all(|c| c.is_ascii_alphabetic()) => out.push_str(symbol(n)?),
                _ => return None,
            }
            self.i += 1;
        }
    }

    fn atom(&mut self) -> Option<String> {
        let tok = self.t.get(self.i)?;
        self.i += 1;
        Some(match tok {
            Tok::Open => {
                self.depth += 1;
                if self.depth > 32 {
                    return None;
                }
                let inner = self.seq()?;
                if !matches!(self.t.get(self.i), Some(Tok::Close)) {
                    return None;
                }
                self.i += 1;
                self.depth -= 1;
                inner
            }
            Tok::Close => return None,
            Tok::Sup => script(&self.arg()?, true),
            Tok::Sub => script(&self.arg()?, false),
            Tok::Ch('\'') => "′".into(),
            Tok::Ch('-') => "−".into(),
            
            Tok::Ch('&') => return None,
            Tok::Ch(c) => c.to_string(),
            Tok::Cmd(name) => match name.as_str() {
                "frac" | "dfrac" | "tfrac" | "cfrac" => {
                    let (a, b) = (self.arg()?, self.arg()?);
                    format!("{}/{}", wrap(a.trim()), wrap(b.trim()))
                }
                "sqrt" => {
                    let mut index = String::new();
                    if matches!(self.t.get(self.i), Some(Tok::Ch('['))) {
                        self.i += 1;
                        while !matches!(self.t.get(self.i)?, Tok::Ch(']')) {
                            index.push_str(&self.atom()?);
                        }
                        self.i += 1;
                    }
                    let x = self.arg()?;
                    format!("{}√{}", if index.is_empty() { String::new() } else { script(&index, true) }, wrap(x.trim()))
                }
                "text" | "textrm" | "textit" | "textbf" | "textsf" | "texttt" | "mbox" | "textnormal" => self.raw_group()?,
                "mathrm" | "mathit" | "mathbf" | "mathsf" | "mathtt" | "boldsymbol" | "bm" | "mathcal" | "mathscr"
                | "mathfrak" | "operatorname" => self.arg()?,
                "mathbb" => self.arg()?,
                "pmod" => format!(" (mod {})", self.arg()?),
                "binom" | "dbinom" | "tbinom" => {
                    let (a, b) = (self.arg()?, self.arg()?);
                    format!("C({}, {})", a.trim(), b.trim())
                }
                "not" => {
                    let next = self.arg()?;
                    match next.as_str() {
                        "=" => "≠".into(),
                        "∈" => "∉".into(),
                        "≡" => "≢".into(),
                        _ => return None,
                    }
                }
                other => {
                    let s = symbol(other)?;
                    // \left. and \right. : an invisible delimiter
                    if matches!(other, "left" | "right") && matches!(self.t.get(self.i), Some(Tok::Ch('.'))) {
                        self.i += 1;
                    }
                    // \{ after \left / \right and others: a delimiter character
                    s.to_owned()
                }
            },
        })
    }
}

/// The formula as text, or `None` when it does not read well as text.
pub(super) fn to_text(tex: &str) -> Option<String> {
    let toks = tokenize(tex);
    let mut p = P { t: &toks, i: 0, depth: 0 };
    let out = p.seq()?;
    if p.i != toks.len() {
        return None;
    }
    // spaces as written (up to the three of \qquad), none just inside brackets
    let mut tidy = String::with_capacity(out.len());
    let mut spaces = 0;
    let chars: Vec<char> = out.trim().chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == ' ' {
            spaces += 1;
            let after_open = tidy.ends_with('(');
            let before_close = chars[i..].iter().find(|&&n| n != ' ') == Some(&')');
            if spaces > 3 || after_open || before_close {
                continue;
            }
        } else {
            spaces = 0;
        }
        tidy.push(c);
    }
    (!tidy.is_empty()).then_some(tidy)
}

#[cfg(test)]
mod tests {
    use super::to_text;

    #[test]
    fn reads_as_text() {
        assert_eq!(to_text(r"n = \lceil \frac{size}{chunk} \rceil").as_deref(), Some("n = ceil(size/chunk)"));
        assert_eq!(to_text(r"x^2 + y^{10} = z_1").as_deref(), Some("x² + y¹⁰ = z₁"));
        assert_eq!(to_text(r"t_{upload} \approx \frac{n+1}{2}").as_deref(), Some("t_upload ≈ (n+1)/2"));
        assert_eq!(to_text(r"\alpha \leq \sqrt{a^2+b^2}").as_deref(), Some("α ≤ √(a²+b²)"));
        assert_eq!(to_text(r"\text{if } x \in \mathbb{R}").as_deref(), Some("if  x ∈ R"));
        assert_eq!(to_text(r"e^{i\pi} = -1").as_deref(), Some("e^(iπ) = −1"));
        assert_eq!(to_text(r"\left( \frac{a}{b} \right)").as_deref(), Some("(a/b)"));
        assert_eq!(to_text(r"a \not= b").as_deref(), Some("a ≠ b"));
    }

    #[test]
    fn refuses_what_is_not_text() {
        assert_eq!(to_text(r"\begin{pmatrix} a \\ b \end{pmatrix}"), None);
        assert_eq!(to_text(r"\hat{x}"), None);
        assert_eq!(to_text(r"\frac{1}{"), None);
        assert_eq!(to_text(r"a}"), None);
        assert_eq!(to_text(&"{".repeat(100)), None);
        assert_eq!(to_text(""), None);
    }
}
