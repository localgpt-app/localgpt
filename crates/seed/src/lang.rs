//! The small language a world's program is written in.
//!
//! It looks like JavaScript, so a model writes it without being taught, and
//! it is read and run by the code in this crate, never by an engine: its
//! only values are numbers and lists, and its only outside words are the
//! commands in [`crate::run::Api`]. There is no text, no object, no clock
//! and no way to reach a file, so a program from a stranger can shape a
//! world and nothing else. Its limits are counted in steps and in depth,
//! never in seconds, so a slow machine builds the same world as a fast one.

use std::rc::Rc;

use crate::maths::clamp;
use crate::recipe::{KINDS, hex_color};

/// The longest program, in UTF-16 units (JavaScript's letters).
pub const MAX_PROGRAM: usize = 9000;
/// How deep signs, brackets and blocks may nest.
const MAX_NEST: usize = 44;

/// Why a program was refused or stopped, and on which line of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Oops {
    pub text: String,
    /// From 1; 0 when no line is to blame.
    pub line: u32,
}

impl Oops {
    pub fn new(text: impl Into<String>, line: u32) -> Self {
        Self {
            text: text.into(),
            line,
        }
    }
}

impl std::fmt::Display for Oops {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line > 0 {
            write!(f, "Line {}: ", self.line)?;
        }
        f.write_str(&self.text)
    }
}

impl std::error::Error for Oops {}

// ---------------------------------------------------------------------------
// Words
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tok {
    Num,
    Word,
    Sign,
    End,
}

#[derive(Clone, Debug)]
struct Token {
    kind: Tok,
    text: String,
    number: f64,
    line: u32,
    /// It starts a line, which can end the statement before it.
    fresh: bool,
}

/// Longest first, so `**=` is not read as `**` and `=`.
const SIGNS: [&str; 22] = [
    "===", "!==", "**=", "<<=", ">>=", "==", "!=", "<=", ">=", "&&", "||", "++", "--", "+=", "-=",
    "*=", "/=", "%=", "**", "<<", ">>", "=>",
];

fn is_letter(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$'
}

fn is_word_char(c: char) -> bool {
    is_letter(c) || c.is_ascii_digit()
}

fn starts(src: &[char], at: usize, with: &str) -> bool {
    with.chars()
        .enumerate()
        .all(|(k, c)| src.get(at + k) == Some(&c))
}

fn lex(text: &str, version: u32) -> Result<Vec<Token>, Oops> {
    let long = text.encode_utf16().count();
    if long > MAX_PROGRAM {
        return Err(Oops::new(
            format!("The program is too long ({long} characters, the limit is {MAX_PROGRAM})"),
            0,
        ));
    }
    let src: Vec<char> = text.chars().collect();
    let at = |i: usize| src.get(i).copied().unwrap_or('\0');
    let digit = |i: usize| at(i).is_ascii_digit();
    let mut out = Vec::new();
    let (mut i, mut line, mut fresh) = (0usize, 1u32, false);
    while i < src.len() {
        let c = src[i];
        if c == '\n' {
            line += 1;
            fresh = true;
            i += 1;
            continue;
        }
        if matches!(c, ' ' | '\t' | '\r') {
            i += 1;
            continue;
        }
        if starts(&src, i, "//") {
            while i < src.len() && src[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if starts(&src, i, "/*") {
            let Some(end) = (i + 2..src.len()).find(|&k| starts(&src, k, "*/")) else {
                return Err(Oops::new("A comment is never closed", line));
            };
            for &c in &src[i..end] {
                if c == '\n' {
                    line += 1;
                    fresh = true;
                }
            }
            i = end + 2;
            continue;
        }
        let begin = i;
        let mut t = Token {
            kind: Tok::End,
            text: String::new(),
            number: 0.0,
            line,
            fresh,
        };
        fresh = false;
        if c.is_ascii_digit() || (c == '.' && digit(i + 1)) {
            t.kind = Tok::Num;
            if c == '0' && matches!(at(i + 1), 'x' | 'X') {
                i += 2;
                let (mut n, mut k) = (0.0, 0);
                while let Some(d) = at(i).to_digit(16) {
                    n = n * 16.0 + f64::from(d);
                    i += 1;
                    k += 1;
                }
                if !(1..=8).contains(&k) {
                    return Err(Oops::new("Odd number", line));
                }
                t.number = n;
            } else {
                // Read by hand: at most 15 digits count, so every reader
                // gets the same double.
                let (mut m, mut used, mut ex, mut dot) = (0.0f64, 0, 0i32, false);
                loop {
                    if at(i) == '.' && !dot {
                        dot = true;
                        i += 1;
                        continue;
                    }
                    let Some(d) = at(i).to_digit(10) else { break };
                    if used < 15 {
                        m = m * 10.0 + f64::from(d);
                        if m > 0.0 {
                            used += 1;
                        }
                        if dot {
                            ex -= 1;
                        }
                    } else if !dot {
                        ex += 1;
                    }
                    i += 1;
                }
                if matches!(at(i), 'e' | 'E') && (digit(i + 1) || matches!(at(i + 1), '+' | '-')) {
                    let (mut sign, mut e) = (1, 0);
                    i += 1;
                    if at(i) == '-' {
                        sign = -1;
                        i += 1;
                    } else if at(i) == '+' {
                        i += 1;
                    }
                    while let Some(d) = at(i).to_digit(10) {
                        e = 99.min(e * 10 + d as i32);
                        i += 1;
                    }
                    ex += sign * e;
                }
                let ex = clamp(f64::from(ex), -30.0, 30.0) as i32;
                let mut p = 1.0;
                for _ in 0..ex.abs() {
                    p *= 10.0;
                }
                t.number = if ex < 0 { m / p } else { m * p };
            }
            if is_letter(at(i)) {
                let odd: String = src[begin..=i].iter().collect();
                return Err(Oops::new(format!("Odd number near \"{odd}\""), line));
            }
            t.text = src[begin..i].iter().collect();
        } else if is_letter(c) {
            while is_word_char(at(i)) {
                i += 1;
            }
            t.kind = Tok::Word;
            t.text = src[begin..i].iter().collect();
            if t.text == "Math" && at(i) == '.' {
                // `Math.sin` is read as `sin`, the core's own.
                i += 1;
                fresh = t.fresh;
                continue;
            }
        } else if matches!(c, '"' | '\'' | '`') {
            let end = (i + 1..src.len()).find(|&k| src[k] == c);
            let Some(end) = end.filter(|e| e - i <= 40) else {
                return Err(Oops::new("A quoted word is never closed", line));
            };
            let word: String = src[i + 1..end].iter().collect();
            i = end + 1;
            let color = word.starts_with('#').then(|| hex_color(&word)).flatten();
            let kind = KINDS.iter().position(|k| *k == word.to_lowercase());
            t.kind = Tok::Num;
            (t.number, t.text) = match (color, kind) {
                (Some(c), _) => (f64::from(c), format!("\"#{c:06x}\"")),
                (None, Some(k)) => (k as f64, format!("\"{}\"", KINDS[k])),
                (None, None) => {
                    let shown: String = word
                        .chars()
                        .take(24)
                        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
                        .collect();
                    return Err(Oops::new(
                        format!("\"{shown}\" is not a #rrggbb colour or a plant name"),
                        line,
                    ));
                }
            };
        } else {
            t.kind = Tok::Sign;
            t.text = match SIGNS.iter().find(|s| starts(&src, i, s)) {
                Some(s) => (*s).to_string(),
                None if "+-*/%<>=!&|^?:;,.(){}[]".contains(c) => c.to_string(),
                None if c == '@' && version > 1 => c.to_string(),
                None => {
                    let shown = if c > ' ' && c < '\x7f' { c } else { '?' };
                    return Err(Oops::new(
                        format!("\"{shown}\" is not part of the language"),
                        line,
                    ));
                }
            };
            i += t.text.len();
        }
        out.push(t);
    }
    out.push(Token {
        kind: Tok::End,
        text: String::new(),
        number: 0.0,
        line,
        fresh: true,
    });
    Ok(out)
}

// ---------------------------------------------------------------------------
// The tree
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Less,
    More,
    AtMost,
    AtLeast,
    Same,
    Differs,
    And,
    Or,
    Xor,
    Left,
    Right,
}

#[derive(Debug)]
pub enum Expr {
    Num(f64),
    Name(String, u32),
    List(Vec<Rc<Expr>>, u32),
    Neg(Rc<Expr>, u32),
    Not(Rc<Expr>),
    If(Rc<Expr>, Rc<Expr>, Rc<Expr>),
    /// `&&` and `||`, which run their second half only when it matters.
    Both(Rc<Expr>, Rc<Expr>),
    Either(Rc<Expr>, Rc<Expr>),
    Length(Rc<Expr>, u32),
    Item(Rc<Expr>, Rc<Expr>, u32),
    Push(Rc<Expr>, Rc<Expr>, u32),
    Pair(Sign, Rc<Expr>, Rc<Expr>, u32),
    Set {
        /// A name or a list's item.
        target: Rc<Expr>,
        value: Rc<Expr>,
        /// `i++` is what `i` was.
        old: bool,
        line: u32,
    },
    Call(String, Vec<Rc<Expr>>, u32),
}

#[derive(Debug)]
pub enum Names {
    One(String),
    /// `[a, b]` taken apart.
    Each(Vec<String>),
}

#[derive(Debug)]
pub enum Stmt {
    Block(Vec<Stmt>),
    /// Several statements in the scope they stand in.
    Many(Vec<Stmt>),
    Let(Names, Rc<Expr>, u32),
    Do(Rc<Expr>, u32),
    When(Rc<Expr>, Box<Stmt>, Option<Box<Stmt>>, u32),
    Loop {
        first: Option<Box<Stmt>>,
        test: Option<Rc<Expr>>,
        step: Option<Box<Stmt>>,
        body: Box<Stmt>,
        line: u32,
    },
    Each(Names, Rc<Expr>, Box<Stmt>, u32),
    Return(Option<Rc<Expr>>, u32),
    Break,
    Continue,
    /// `@612,40,5312/590;` (version 2): the statements after it draw their
    /// random numbers from the 612th on, 40 of them, then from the 5312th;
    /// in the reading before `land()`, from the 590th.
    Mark(Mark),
    /// `apart chimney { … }` (version 2): what is inside draws from a stream
    /// of its own, so it shifts nothing outside.
    Apart(String, Box<Stmt>, u32),
}

/// Where in the program's stream of random numbers to go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub from: u64,
    /// After so many, from there.
    pub then: Option<(u64, u64)>,
    pub before_land: u64,
}

#[derive(Debug)]
pub struct Function {
    pub name: String,
    pub params: Vec<(String, Option<Rc<Expr>>)>,
    pub body: Stmt,
}

#[derive(Debug)]
pub struct Tree {
    pub body: Vec<Stmt>,
    pub functions: Vec<Function>,
    tokens: Vec<Token>,
    /// Where a line's end closed a statement: before these tokens.
    closed: Vec<bool>,
}

const RESERVED: [&str; 31] = [
    "let", "const", "var", "if", "else", "for", "while", "do", "function", "return", "break",
    "continue", "of", "in", "new", "this", "class", "switch", "case", "try", "throw", "import",
    "export", "async", "await", "eval", "typeof", "delete", "void", "yield", "with",
];

struct Parser {
    version: u32,
    toks: Vec<Token>,
    closed: Vec<bool>,
    functions: Vec<Function>,
    /// Names taken by a function, which a body may call before its end.
    taken: Vec<String>,
    p: usize,
    nest: usize,
    in_function: bool,
    in_loop: bool,
}

type Parsed<T> = Result<T, Oops>;

fn short(text: &str) -> String {
    text.chars().take(16).collect()
}

/// How tightly each sign binds. Climbing by number keeps the parser
/// shallow, since hosts differ in how deep they can go.
fn binding(sign: &str) -> Option<(u8, Option<Sign>)> {
    Some(match sign {
        "||" | "&&" => (if sign == "||" { 1 } else { 2 }, None),
        "|" => (3, Some(Sign::Or)),
        "^" => (4, Some(Sign::Xor)),
        "&" => (5, Some(Sign::And)),
        "==" | "===" => (6, Some(Sign::Same)),
        "!=" | "!==" => (6, Some(Sign::Differs)),
        "<" => (7, Some(Sign::Less)),
        ">" => (7, Some(Sign::More)),
        "<=" => (7, Some(Sign::AtMost)),
        ">=" => (7, Some(Sign::AtLeast)),
        "<<" => (8, Some(Sign::Left)),
        ">>" => (8, Some(Sign::Right)),
        "+" => (9, Some(Sign::Add)),
        "-" => (9, Some(Sign::Sub)),
        "*" => (10, Some(Sign::Mul)),
        "/" => (10, Some(Sign::Div)),
        "%" => (10, Some(Sign::Rem)),
        _ => return None,
    })
}

impl Parser {
    fn cur(&self) -> &Token {
        &self.toks[self.p]
    }
    fn line(&self) -> u32 {
        self.cur().line
    }
    fn is(&self, text: &str) -> bool {
        let t = self.cur();
        t.text == text && !matches!(t.kind, Tok::Num | Tok::End)
    }
    fn fail<T>(&self, text: impl Into<String>) -> Parsed<T> {
        Err(Oops::new(text, self.line()))
    }
    fn eat(&mut self, text: &str) -> bool {
        let yes = self.is(text);
        if yes {
            self.p += 1;
        }
        yes
    }
    fn need(&mut self, text: &str) -> Parsed<()> {
        if self.eat(text) {
            return Ok(());
        }
        let found = match self.cur().kind {
            Tok::End => " before the end".to_string(),
            _ => format!(" but found \"{}\"", short(&self.cur().text)),
        };
        self.fail(format!("Expected \"{text}\"{found}"))
    }
    fn name(&mut self) -> Parsed<String> {
        let t = self.cur();
        if t.kind != Tok::Word || RESERVED.contains(&t.text.as_str()) {
            return self.fail(format!("Expected a name but found \"{}\"", short(&t.text)));
        }
        let name = t.text.clone();
        self.p += 1;
        Ok(name)
    }
    fn deeper(&mut self) -> Parsed<()> {
        self.nest += 1;
        if self.nest > MAX_NEST {
            return self.fail("Too deeply nested");
        }
        Ok(())
    }
    fn deep<T>(&mut self, f: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        self.deeper()?;
        let r = f(self)?;
        self.nest -= 1;
        Ok(r)
    }
    fn end_statement(&mut self) -> Parsed<()> {
        if self.eat(";") || self.is("}") || self.cur().kind == Tok::End {
            return Ok(());
        }
        if self.cur().fresh {
            self.closed[self.p] = true;
            return Ok(());
        }
        self.fail(format!(
            "Expected \";\" but found \"{}\"",
            short(&self.cur().text)
        ))
    }

    fn settable(&self, e: &Expr) -> Parsed<()> {
        if matches!(e, Expr::Name(..) | Expr::Item(..)) {
            return Ok(());
        }
        self.fail("Only a name or a list item can be set")
    }

    fn expr(&mut self) -> Parsed<Rc<Expr>> {
        self.deep(|s| {
            let line = s.line();
            let a = s.chain(1)?;
            if s.eat("?") {
                let b = s.expr()?;
                s.need(":")?;
                let c = s.expr()?;
                return Ok(Rc::new(Expr::If(a, b, c)));
            }
            if s.cur().kind == Tok::Sign {
                let sign = match s.cur().text.as_str() {
                    "=" => None,
                    "+=" => Some(Sign::Add),
                    "-=" => Some(Sign::Sub),
                    "*=" => Some(Sign::Mul),
                    "/=" => Some(Sign::Div),
                    "%=" => Some(Sign::Rem),
                    "**=" => Some(Sign::Pow),
                    _ => return Ok(a),
                };
                s.settable(&a)?;
                s.p += 1;
                let v = s.expr()?;
                return Ok(Rc::new(Expr::Set {
                    target: a.clone(),
                    value: match sign {
                        None => v,
                        Some(sign) => Rc::new(Expr::Pair(sign, a, v, line)),
                    },
                    old: false,
                    line,
                }));
            }
            Ok(a)
        })
    }

    fn chain(&mut self, least: u8) -> Parsed<Rc<Expr>> {
        let mut a = self.unary()?;
        let mut long = 0;
        loop {
            let line = self.line();
            let bound = (self.cur().kind == Tok::Sign)
                .then(|| binding(&self.cur().text))
                .flatten();
            let Some((k, sign)) = bound.filter(|(k, _)| *k >= least) else {
                return Ok(a);
            };
            self.p += 1;
            self.deeper()?;
            let b = self.chain(k + 1)?;
            self.nest -= 1;
            long += 1;
            if long > MAX_NEST {
                return self.fail("Too long a sum");
            }
            a = Rc::new(match (sign, k) {
                (Some(sign), _) => Expr::Pair(sign, a, b, line),
                (None, 1) => Expr::Either(a, b),
                (None, _) => Expr::Both(a, b),
            });
        }
    }

    fn unary(&mut self) -> Parsed<Rc<Expr>> {
        self.deep(|s| {
            let line = s.line();
            if s.eat("-") {
                return Ok(Rc::new(Expr::Neg(s.unary()?, line)));
            }
            if s.eat("+") {
                return s.unary();
            }
            if s.eat("!") {
                return Ok(Rc::new(Expr::Not(s.unary()?)));
            }
            for (text, sign) in [("++", Sign::Add), ("--", Sign::Sub)] {
                if s.eat(text) {
                    let a = s.postfix()?;
                    s.settable(&a)?;
                    return Ok(one_more(a, sign, false, line));
                }
            }
            let a = s.postfix()?;
            if s.eat("**") {
                let b = s.unary()?;
                return Ok(Rc::new(Expr::Pair(Sign::Pow, a, b, line)));
            }
            Ok(a)
        })
    }

    fn postfix(&mut self) -> Parsed<Rc<Expr>> {
        let mut a = self.primary()?;
        let mut long = 0;
        loop {
            let line = self.line();
            long += 1;
            if long > 12 {
                return self.fail("Too deeply nested");
            }
            if self.eat("[") {
                let i = self.expr()?;
                self.need("]")?;
                a = Rc::new(Expr::Item(a, i, line));
            } else if self.eat(".") {
                let member = self.name()?;
                match member.as_str() {
                    "length" => a = Rc::new(Expr::Length(a, line)),
                    "push" => {
                        self.need("(")?;
                        let v = self.expr()?;
                        self.need(")")?;
                        a = Rc::new(Expr::Push(a, v, line));
                    }
                    other => {
                        return self.fail(format!("\"{}\" does not exist here", short(other)));
                    }
                }
            } else if (self.is("++") || self.is("--")) && !self.cur().fresh {
                let sign = if self.is("++") { Sign::Add } else { Sign::Sub };
                self.p += 1;
                self.settable(&a)?;
                return Ok(one_more(a, sign, true, line));
            } else {
                return Ok(a);
            }
        }
    }

    fn list(&mut self, close: &str) -> Parsed<Vec<Rc<Expr>>> {
        let mut l = Vec::new();
        while !self.is(close) {
            l.push(self.expr()?);
            if !self.eat(",") {
                break;
            }
        }
        self.need(close)?;
        Ok(l)
    }

    fn primary(&mut self) -> Parsed<Rc<Expr>> {
        let (kind, line) = (self.cur().kind, self.line());
        if kind == Tok::Num {
            let n = self.cur().number;
            self.p += 1;
            return Ok(Rc::new(Expr::Num(n)));
        }
        if self.eat("(") {
            let e = self.expr()?;
            self.need(")")?;
            return Ok(e);
        }
        if self.eat("[") {
            let l = self.list("]")?;
            return Ok(Rc::new(Expr::List(l, line)));
        }
        if kind == Tok::Word {
            let known = match self.cur().text.as_str() {
                "true" => Some(1.0),
                "false" | "null" | "undefined" => Some(0.0),
                _ => None,
            };
            if let Some(n) = known {
                self.p += 1;
                return Ok(Rc::new(Expr::Num(n)));
            }
            let name = self.name()?;
            if self.eat("(") {
                let l = self.list(")")?;
                if l.len() > 16 {
                    return self.fail("Too many values");
                }
                return Ok(Rc::new(Expr::Call(name, l, line)));
            }
            return Ok(Rc::new(Expr::Name(name, line)));
        }
        if kind == Tok::End {
            return self.fail("The program stops in the middle");
        }
        self.fail(format!("Did not expect \"{}\"", short(&self.cur().text)))
    }

    fn names(&mut self) -> Parsed<Names> {
        if self.eat("[") {
            let mut l = Vec::new();
            while !self.is("]") {
                l.push(self.name()?);
                if !self.eat(",") {
                    break;
                }
            }
            self.need("]")?;
            return Ok(Names::Each(l));
        }
        Ok(Names::One(self.name()?))
    }

    fn is_declaration(&self) -> bool {
        self.is("let") || self.is("const") || self.is("var")
    }

    fn declaration(&mut self) -> Parsed<Stmt> {
        let mut l = Vec::new();
        loop {
            let line = self.line();
            let names = self.names()?;
            let value = if self.eat("=") {
                self.expr()?
            } else {
                Rc::new(Expr::Num(0.0))
            };
            l.push(Stmt::Let(names, value, line));
            if !self.eat(",") {
                break;
            }
        }
        Ok(if l.len() == 1 {
            l.remove(0)
        } else {
            Stmt::Many(l)
        })
    }

    fn block(&mut self) -> Parsed<Stmt> {
        self.deep(|s| {
            if s.eat("{") {
                let mut l = Vec::new();
                while !s.is("}") {
                    if s.cur().kind == Tok::End {
                        return s.fail("A \"{\" is never closed");
                    }
                    l.push(s.statement()?);
                }
                s.p += 1;
                return Ok(Stmt::Block(l));
            }
            Ok(Stmt::Block(vec![s.statement()?]))
        })
    }

    fn looped(&mut self) -> Parsed<Box<Stmt>> {
        let was = std::mem::replace(&mut self.in_loop, true);
        let b = self.block()?;
        self.in_loop = was;
        Ok(Box::new(b))
    }

    fn statement(&mut self) -> Parsed<Stmt> {
        let line = self.line();
        if self.eat(";") {
            return Ok(Stmt::Block(Vec::new()));
        }
        if self.is("{") {
            return self.block();
        }
        if self.version > 1 && self.eat("@") {
            return self.mark();
        }
        if self.version > 1
            && self.is("apart")
            && self.toks[self.p + 1].kind == Tok::Word
            && self.toks[self.p + 2].text == "{"
        {
            self.p += 1;
            let name = self.name()?;
            return Ok(Stmt::Apart(name, Box::new(self.block()?), line));
        }
        if self.is_declaration() {
            self.p += 1;
            let d = self.declaration()?;
            self.end_statement()?;
            return Ok(d);
        }
        if self.eat("if") {
            self.need("(")?;
            let test = self.expr()?;
            self.need(")")?;
            let then = Box::new(self.block()?);
            let other = if self.eat("else") {
                Some(Box::new(self.block()?))
            } else {
                None
            };
            return Ok(Stmt::When(test, then, other, line));
        }
        if self.eat("while") {
            self.need("(")?;
            let test = self.expr()?;
            self.need(")")?;
            let body = self.looped()?;
            return Ok(Stmt::Loop {
                first: None,
                test: Some(test),
                step: None,
                body,
                line,
            });
        }
        if self.eat("for") {
            return self.for_loop(line);
        }
        if self.eat("function") {
            return self.function();
        }
        if self.eat("return") {
            if !self.in_function {
                return self.fail("\"return\" only works in a function");
            }
            let value = if self.is(";") || self.is("}") || self.cur().fresh {
                None
            } else {
                Some(self.expr()?)
            };
            self.end_statement()?;
            return Ok(Stmt::Return(value, line));
        }
        if self.is("break") || self.is("continue") {
            let word = self.cur().text.clone();
            if !self.in_loop {
                return self.fail(format!("\"{word}\" only works in a loop"));
            }
            self.p += 1;
            self.end_statement()?;
            return Ok(if word == "break" {
                Stmt::Break
            } else {
                Stmt::Continue
            });
        }
        let e = self.expr()?;
        if self.eat(",") {
            let f = self.expr()?;
            self.end_statement()?;
            return Ok(Stmt::Many(vec![Stmt::Do(e, line), Stmt::Do(f, line)]));
        }
        self.end_statement()?;
        Ok(Stmt::Do(e, line))
    }

    fn for_loop(&mut self, line: u32) -> Parsed<Stmt> {
        self.need("(")?;
        let mut first = None;
        if self.is_declaration() {
            self.p += 1;
            let begin = self.p;
            let names = self.names()?;
            if self.eat("of") {
                let over = self.expr()?;
                self.need(")")?;
                let body = self.looped()?;
                return Ok(Stmt::Each(names, over, body, line));
            }
            self.p = begin;
            first = Some(Box::new(self.declaration()?));
        } else if !self.is(";") {
            first = Some(Box::new(Stmt::Do(self.expr()?, line)));
        }
        self.need(";")?;
        let test = if self.is(";") {
            None
        } else {
            Some(self.expr()?)
        };
        self.need(";")?;
        let mut step = None;
        if !self.is(")") {
            let mut l = vec![Stmt::Do(self.expr()?, line)];
            while self.eat(",") {
                l.push(Stmt::Do(self.expr()?, line));
            }
            step = Some(Box::new(Stmt::Many(l)));
        }
        self.need(")")?;
        let body = self.looped()?;
        Ok(Stmt::Loop {
            first,
            test,
            step,
            body,
            line,
        })
    }

    fn mark(&mut self) -> Parsed<Stmt> {
        if self.in_function || self.in_loop || self.nest > 0 {
            return self.fail("A mark only works at the top level");
        }
        let from = self.whole()?;
        let then = if self.eat(",") {
            let len = self.whole()?;
            self.need(",")?;
            Some((len, self.whole()?))
        } else {
            None
        };
        let before_land = if self.eat("/") { self.whole()? } else { from };
        self.end_statement()?;
        Ok(Stmt::Mark(Mark {
            from,
            then,
            before_land,
        }))
    }

    fn whole(&mut self) -> Parsed<u64> {
        let t = self.cur();
        if t.kind != Tok::Num || t.number != t.number.floor() || t.number > 1e9 {
            return self.fail("A mark needs a whole number");
        }
        let n = t.number as u64;
        self.p += 1;
        Ok(n)
    }

    fn function(&mut self) -> Parsed<Stmt> {
        if self.in_function || self.nest > 0 {
            return self.fail("A function can only be written at the top level");
        }
        let name = self.name()?;
        if self.taken.contains(&name) {
            return self.fail(format!("Two functions are called {name}"));
        }
        self.need("(")?;
        let mut params = Vec::new();
        while !self.is(")") {
            let param = self.name()?;
            let default = if self.eat("=") {
                Some(self.expr()?)
            } else {
                None
            };
            params.push((param, default));
            if !self.eat(",") {
                break;
            }
        }
        self.need(")")?;
        self.taken.push(name.clone());
        if !self.is("{") {
            return self.fail("Expected \"{\"");
        }
        self.in_function = true;
        let was = std::mem::replace(&mut self.in_loop, false);
        let body = self.block()?;
        self.in_loop = was;
        self.in_function = false;
        self.functions.push(Function { name, params, body });
        Ok(Stmt::Block(Vec::new()))
    }
}

/// `a++` and its like: `a = a + 1`.
fn one_more(a: Rc<Expr>, sign: Sign, old: bool, line: u32) -> Rc<Expr> {
    Rc::new(Expr::Set {
        target: a.clone(),
        value: Rc::new(Expr::Pair(sign, a, Rc::new(Expr::Num(1.0)), line)),
        old,
        line,
    })
}

/// Read a program as a version of the core reads it: 2 has two words more
/// than 1, [`Stmt::Mark`] and [`Stmt::Apart`].
pub fn parse(text: &str, version: u32) -> Result<Tree, Oops> {
    let toks = lex(text, version)?;
    let mut p = Parser {
        version,
        closed: vec![false; toks.len()],
        toks,
        functions: Vec::new(),
        taken: Vec::new(),
        p: 0,
        nest: 0,
        in_function: false,
        in_loop: false,
    };
    let mut body = Vec::new();
    while p.cur().kind != Tok::End {
        body.push(p.statement()?);
    }
    Ok(Tree {
        body,
        functions: p.functions,
        tokens: p.toks,
        closed: p.closed,
    })
}

// ---------------------------------------------------------------------------
// The text again
// ---------------------------------------------------------------------------

/// The version a program needs: 1 unless it uses a word only 2 has, so that
/// a world with neither keeps its code. For one that reads in neither, the
/// one that gets further, whose complaint is the one to hear.
pub fn version_of(text: &str) -> u32 {
    let Err(first) = parse(text, 1) else {
        return 1;
    };
    match parse(text, 2) {
        Err(second) if second == first => 1,
        _ => 2,
    }
}

/// The smallest text with the same meaning: what goes into a share code.
pub fn squeeze(text: &str, version: u32) -> Result<String, Oops> {
    let tree = parse(text, version)?;
    Ok(joined(&tree, |_| None))
}

/// A tree's tokens as text again, with `instead` of some, by their place.
fn joined<'s>(tree: &Tree, instead: impl Fn(usize) -> Option<&'s str>) -> String {
    let mut o = String::new();
    let mut after = false; // something stands before this on its statement
    for (i, (t, closed)) in tree.tokens.iter().zip(&tree.closed).enumerate() {
        if t.kind == Tok::End {
            break;
        }
        let v = match t.text.as_str() {
            _ if instead(i).is_some() => instead(i).unwrap_or_default(),
            "const" | "var" if t.kind == Tok::Word => "let",
            v => v,
        };
        if *closed && !o.is_empty() && !o.ends_with([';', '{']) {
            o.push(';');
            after = false;
        }
        if v == "}" && o.ends_with(';') && !in_for_head(&o) {
            o.pop();
        }
        if after && o.ends_with(is_word_char) && v.starts_with(is_word_char) {
            o.push(' ');
        }
        if after && o.ends_with(['+', '-']) && o.chars().last() == v.chars().next() {
            o.push(' ');
        }
        o.push_str(v);
        after = true;
    }
    if o.ends_with(';') {
        o.pop();
    }
    o
}

/// A number a program names at its top (`let houses=8;`), which a person
/// can set without reading the rest: its name, its value, and where its
/// text is.
struct Knob<'t> {
    name: &'t str,
    value: f64,
    /// The number's token, and whether a minus stands before it.
    at: usize,
    minus: bool,
}

fn knobs_in(tree: &Tree) -> Vec<Knob<'_>> {
    let t = &tree.tokens;
    let is = |i: usize, text: &str| t.get(i).is_some_and(|t| t.text == text);
    let ends = |i: usize| {
        t.get(i)
            .is_none_or(|t| t.kind == Tok::End || t.text == ";" || t.text == ",")
            || tree.closed.get(i) == Some(&true)
    };
    let mut out = Vec::new();
    let (mut depth, mut naming) = (0i32, false);
    for i in 0..t.len() {
        match t[i].text.as_str() {
            "{" | "(" | "[" => depth += 1,
            "}" | ")" | "]" => depth -= 1,
            _ => {}
        }
        if depth != 0 {
            continue;
        }
        let word = t[i].kind == Tok::Word;
        if word && matches!(t[i].text.as_str(), "let" | "const" | "var") {
            naming = true;
        } else if t[i].text == ";" || tree.closed[i] {
            naming = false;
        }
        let begins = naming && (is(i, "let") || is(i, "const") || is(i, "var") || is(i, ","));
        if !begins || t.get(i + 1).is_none_or(|t| t.kind != Tok::Word) || !is(i + 2, "=") {
            continue;
        }
        let minus = is(i + 3, "-");
        let at = i + 3 + usize::from(minus);
        // A quoted colour is a number to the program, but not one to turn.
        let number = |t: &Token| t.kind == Tok::Num && !t.text.starts_with('"');
        if t.get(at).is_some_and(number) && ends(at + 1) {
            let value = t[at].number;
            out.push(Knob {
                name: &t[i + 1].text,
                value: if minus { -value } else { value },
                at,
                minus,
            });
        }
    }
    out
}

/// The numbers a program names at its top, in order: `let houses=8`.
pub fn knobs(text: &str, version: u32) -> Vec<(String, f64)> {
    parse(text, version).map_or_else(
        |_| Vec::new(),
        |tree| {
            knobs_in(&tree)
                .into_iter()
                .map(|k| (k.name.to_string(), k.value))
                .collect()
        },
    )
}

/// The program with one of its [`knobs`] set; `None` when it has none of
/// that name.
pub fn set_knob(text: &str, version: u32, name: &str, value: f64) -> Option<String> {
    let tree = parse(text, version).ok()?;
    let knob = knobs_in(&tree).into_iter().find(|k| k.name == name)?;
    // As the language writes a number: no exponent, no sign of its own.
    let digits = format!("{}", value.abs());
    let number = if value < 0.0 {
        format!("-{digits}")
    } else {
        digits
    };
    let (at, minus) = (knob.at, knob.minus);
    Some(joined(&tree, |i| {
        if i == at {
            Some(number.as_str())
        } else if minus && i + 1 == at {
            Some("")
        } else {
            None
        }
    }))
}

/// The text so far ends inside `for(…;`, whose `;` means something.
fn in_for_head(o: &str) -> bool {
    let open = o.rfind(')').map_or(0, |i| i + 1);
    o[open..].contains("for(")
}

/// Laid out for reading, a statement to a line. Text that does not read is
/// handed back as it was.
pub fn pretty(text: &str) -> String {
    let Ok(toks) = lex(text, 2) else {
        return text.to_string();
    };
    let mut o = String::new();
    let (mut indent, mut inside) = (0i32, 0i32);
    let mut last = String::new();
    fn line(o: &mut String, indent: i32) {
        o.truncate(o.trim_end_matches(' ').len());
        o.push('\n');
        for _ in 0..indent.max(0) {
            o.push_str("  ");
        }
    }
    fn trim_one(o: &mut String) {
        if o.ends_with(' ') {
            o.pop();
        }
    }
    let opens = |last: &str| {
        last.is_empty()
            || last.ends_with("return")
            || last.starts_with([
                '(', '[', ',', ';', '{', '=', '<', '>', '+', '-', '*', '/', '%', '&', '|', '?', ':',
            ])
    };
    for (i, t) in toks.iter().enumerate() {
        if t.kind == Tok::End {
            break;
        }
        let v = t.text.as_str();
        let next = toks.get(i + 1).filter(|n| n.kind != Tok::End);
        let next_is = |s: &str| next.is_some_and(|n| n.text == s);
        match v {
            "(" | "[" => inside += 1,
            ")" | "]" => inside -= 1,
            "}" => {
                indent -= 1;
                line(&mut o, indent);
            }
            _ => {}
        }
        let alone = matches!(
            v,
            "(" | ")" | "[" | "]" | "{" | "}" | ";" | "," | "." | "!" | "@" | "++" | "--"
        );
        let pair =
            t.kind == Tok::Sign && !alone && !(matches!(v, "+" | "-") && opens(last.as_str()));
        if pair {
            trim_one(&mut o);
            o.push(' ');
            o.push_str(v);
            o.push(' ');
        } else if v == "," {
            o.push_str(", ");
        } else if v == ";" {
            o.push(';');
            if inside > 0 {
                o.push(' ');
            } else if !next_is("}") {
                line(&mut o, indent);
            }
        } else if v == "{" {
            trim_one(&mut o);
            o.push_str(" {");
            indent += 1;
            line(&mut o, indent);
        } else if v == "}" {
            o.push('}');
            if next_is("else") {
                o.push(' ');
            } else if !next_is("}") && !next_is(";") {
                line(&mut o, indent);
                if indent == 0 && next.is_some() {
                    line(&mut o, indent);
                }
            }
        } else {
            let wordy = |c: char| is_word_char(c) || c == '"';
            if o.ends_with(wordy) && v.starts_with(wordy) {
                o.push(' ');
            }
            o.push_str(v);
            if matches!(v, "if" | "for" | "while") {
                o.push(' ');
            }
            if v == ")" && next.is_some_and(|n| n.text.starts_with(is_word_char)) {
                o.push(' ');
            }
        }
        last = v.to_string();
    }
    o.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn squeezing_keeps_what_a_line_end_meant() {
        let src = "// a ring\nconst n = 3\nlet a = n - -1\nfor (let i = 0; i < n; i++) {\n  box(i, 0, 0, 1, 1, 1);\n}\nfor(;;){break;}";
        assert_eq!(
            squeeze(src, 1).unwrap(),
            "let n=3;let a=n- -1;for(let i=0;i<n;i++){box(i,0,0,1,1,1)}for(;;){break}"
        );
    }

    #[test]
    fn a_program_says_where_it_stops_reading() {
        let e = parse("let a = 1;\nbox(a, 0, 0", 1).unwrap_err();
        assert_eq!(e.to_string(), "Line 2: Expected \")\" before the end");
        let e = parse("let a = \"teapot\"", 1).unwrap_err();
        assert_eq!(
            e.to_string(),
            "Line 1: \"teapot\" is not a #rrggbb colour or a plant name"
        );
        assert!(parse(&"(".repeat(200), 1).is_err());
        assert!(parse("window.alert(1)", 1).is_err());
        assert!(parse("let a = {b: 1}", 1).is_err());
    }

    #[test]
    fn laid_out_text_means_the_same() {
        let src = "let y=ground(0,0),n=irnd(3,5);function f(a,b=2){if(a>b)return -a;else{return b}}for(let i=0;i<n;i++){push();move(i*-2,y,0);box(0,0,0,1,f(i),1);pop()}";
        let laid = pretty(src);
        assert!(laid.lines().count() > 8, "{laid}");
        assert_eq!(squeeze(&laid, 1).unwrap(), squeeze(src, 1).unwrap());
    }

    #[test]
    fn a_number_named_at_the_top_can_be_set() {
        let p = "let houses=8,far=-2.5,A='#ff8800';let y=ground(0,0);const wide=3\nfunction f(a){let b=4;return a+b}\nfor(let i=0;i<houses;i++)f(i)";
        assert_eq!(
            knobs(p, 1),
            [
                ("houses".into(), 8.0),
                ("far".into(), -2.5),
                ("wide".into(), 3.0)
            ]
        );
        let set = |name, v| set_knob(p, 1, name, v).unwrap();
        assert!(set("houses", 12.0).starts_with("let houses=12,far=-2.5,"));
        assert!(set("far", 4.0).starts_with("let houses=8,far=4,"));
        assert!(set("wide", -0.25).contains("let wide=-0.25;function"));
        assert_eq!(set_knob(p, 1, "b", 1.0), None);
        assert_eq!(set_knob(p, 1, "A", 1.0), None);
        // Setting it to what it is changes nothing but the spacing.
        assert_eq!(set("houses", 8.0), squeeze(p, 1).unwrap());
    }

    #[test]
    fn a_program_is_version_2_only_when_it_needs_to_be() {
        assert_eq!(version_of("let apart = 3;\nbox(apart, 0, 0)"), 1);
        assert_eq!(version_of("apart chimney { ball(rnd(9), 0, 0, 1) }"), 2);
        assert_eq!(version_of("@612;\nball(rnd(9), 0, 0, 1)"), 2);
        // Neither reads these. The complaint worth hearing is the one about
        // what is wrong, not about the word that version 1 stops at.
        assert_eq!(version_of("ball(1, 2"), 1);
        assert_eq!(version_of("apart chimney { ball(1, 2 }"), 2);
    }

    #[test]
    fn a_number_is_set_beside_the_marks_and_they_stay() {
        let p = "@4;let houses=8;@9,3,70;let wide=2\n@12;f(houses)\nfunction f(a){apart x{a=1}}";
        assert_eq!(knobs(p, 2), [("houses".into(), 8.0), ("wide".into(), 2.0)]);
        assert_eq!(
            set_knob(p, 2, "wide", 5.0).unwrap(),
            "@4;let houses=8;@9,3,70;let wide=5;@12;f(houses);function f(a){apart x{a=1}}"
        );
    }
}
