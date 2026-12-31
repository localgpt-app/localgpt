//! A program, ready to run, and the machine that runs it.
//!
//! [`compile`] settles every name to a place, so running needs no look-up,
//! and prices every statement in steps. The machine touches nothing but the
//! program's own numbers and lists and the [`Site`] being built.

use std::collections::HashMap;
use std::rc::Rc;

use crate::lang::{Expr, Mark, Names, Oops, Sign, Stmt, Tree};
use crate::maths::{self, pow, to_i32};
use crate::site::{Phase, Site};

/// The longest list.
const MAX_LIST: usize = 4096;
/// How deep functions may call one another.
const MAX_DEPTH: u32 = 28;
/// The most names one function may hold at a time.
const MAX_NAMES: usize = 200;
/// The most parts a program's tree may unfold to. A program a person or a
/// model writes stays under ten thousand; signs that set what they read,
/// nested in one another, double at each level.
const MAX_NODES: usize = 1_000_000;

/// The commands a program has, and nothing else from outside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    Sin,
    Cos,
    Tan,
    Atan2,
    Atan,
    Sqrt,
    Abs,
    Floor,
    Ceil,
    Round,
    Pow,
    Exp,
    Log,
    Min,
    Max,
    Sign,
    Trunc,
    Hypot,
    Clamp,
    Lerp,
    Smooth,
    Mod,
    Rnd,
    Irnd,
    Chance,
    Pick,
    Noise,
    Ridge,
    Ground,
    Slope,
    Wet,
    Mix,
    Shade,
    Flatten,
    Raise,
    Paint,
    Trail,
    Clear,
    Push,
    Pop,
    Move,
    Turn,
    Tilt,
    Roll,
    Grow,
    Color,
    Glow,
    Solid,
    Spin,
    Bob,
    Box,
    Cyl,
    Cone,
    Ball,
    Ring,
    Gem,
    Roof,
    Lamp,
    Plant,
    Start,
}

/// Each command's word and what a call costs, in steps.
const API: [(&str, Api, i64); 60] = [
    ("sin", Api::Sin, 1),
    ("cos", Api::Cos, 1),
    ("tan", Api::Tan, 1),
    ("atan2", Api::Atan2, 1),
    ("atan", Api::Atan, 1),
    ("sqrt", Api::Sqrt, 1),
    ("abs", Api::Abs, 1),
    ("floor", Api::Floor, 1),
    ("ceil", Api::Ceil, 1),
    ("round", Api::Round, 1),
    ("pow", Api::Pow, 1),
    ("exp", Api::Exp, 1),
    ("log", Api::Log, 1),
    ("min", Api::Min, 1),
    ("max", Api::Max, 1),
    ("sign", Api::Sign, 1),
    ("trunc", Api::Trunc, 1),
    ("hypot", Api::Hypot, 1),
    ("clamp", Api::Clamp, 1),
    ("lerp", Api::Lerp, 1),
    ("smooth", Api::Smooth, 1),
    ("mod", Api::Mod, 1),
    ("rnd", Api::Rnd, 1),
    ("irnd", Api::Irnd, 1),
    ("chance", Api::Chance, 1),
    ("pick", Api::Pick, 1),
    ("noise", Api::Noise, 3),
    ("ridge", Api::Ridge, 3),
    ("ground", Api::Ground, 4),
    ("slope", Api::Slope, 4),
    ("wet", Api::Wet, 4),
    ("mix", Api::Mix, 1),
    ("shade", Api::Shade, 1),
    ("flatten", Api::Flatten, 1),
    ("raise", Api::Raise, 1),
    ("paint", Api::Paint, 1),
    ("trail", Api::Trail, 1),
    ("clear", Api::Clear, 1),
    ("push", Api::Push, 1),
    ("pop", Api::Pop, 1),
    ("move", Api::Move, 1),
    ("turn", Api::Turn, 1),
    ("tilt", Api::Tilt, 1),
    ("roll", Api::Roll, 1),
    ("grow", Api::Grow, 1),
    ("color", Api::Color, 1),
    ("glow", Api::Glow, 1),
    ("solid", Api::Solid, 1),
    ("spin", Api::Spin, 1),
    ("bob", Api::Bob, 1),
    ("box", Api::Box, 4),
    ("cyl", Api::Cyl, 4),
    ("cone", Api::Cone, 4),
    ("ball", Api::Ball, 4),
    ("ring", Api::Ring, 4),
    ("gem", Api::Gem, 4),
    ("roof", Api::Roof, 4),
    ("lamp", Api::Lamp, 4),
    ("plant", Api::Plant, 4),
    ("start", Api::Start, 1),
];

/// The words a program can call.
pub fn commands() -> impl Iterator<Item = &'static str> {
    API.iter().map(|a| a.0)
}

/// What a program holds: a number, or a list by its place in the machine's
/// store. Two names can hold one list, as in JavaScript.
#[derive(Clone, Copy, Debug)]
pub enum Value {
    Num(f64),
    List(u32),
}

const ZERO: Value = Value::Num(0.0);

#[derive(Clone, Copy, Debug)]
enum Place {
    Fixed(f64),
    Local(usize),
    Global(usize),
}

#[derive(Debug)]
enum Ex {
    Num(f64),
    Read(Place),
    List(Vec<Ex>, u32),
    Neg(Box<Ex>, u32),
    Not(Box<Ex>),
    If(Box<[Ex; 3]>),
    Both(Box<[Ex; 2]>),
    Either(Box<[Ex; 2]>),
    Length(Box<Ex>, u32),
    Item(Box<[Ex; 2]>, u32),
    Push(Box<[Ex; 2]>, u32),
    Pair(Sign, Box<[Ex; 2]>, u32),
    SetName(Place, Box<Ex>, bool),
    /// List, place, value.
    SetItem(Box<[Ex; 3]>, bool, u32),
    Call(usize, Vec<Ex>, u32),
    Command(Api, i64, Vec<Ex>, u32),
}

#[derive(Debug)]
enum Bind {
    One(Place),
    Each(Vec<Place>, u32),
}

#[derive(Debug)]
enum St {
    Run(Vec<St>),
    Let(Bind, Ex, i64, u32),
    Do(Ex, i64, u32),
    When(Ex, i64, Box<St>, Option<Box<St>>, u32),
    Loop {
        first: Option<Box<St>>,
        test: Option<Ex>,
        price: i64,
        step: Option<Box<St>>,
        body: Box<St>,
        line: u32,
    },
    Each(Bind, Ex, Box<St>, u32),
    Return(Option<Ex>, i64, u32),
    Break,
    Continue,
    Mark(Mark),
    /// Its name's place in [`Program::apart`].
    Apart(usize, Box<St>, u32),
}

#[derive(Debug)]
struct Function {
    name: String,
    params: Vec<(usize, Option<Ex>)>,
    body: St,
    size: usize,
}

#[derive(Debug)]
pub struct Program {
    main: St,
    functions: Vec<Function>,
    globals: usize,
    /// The names it sets apart, each with random numbers of its own.
    apart: Vec<String>,
}

/// No program at all.
impl Default for Program {
    fn default() -> Self {
        Self {
            main: St::Run(Vec::new()),
            functions: Vec::new(),
            globals: 0,
            apart: Vec::new(),
        }
    }
}

impl Program {
    pub fn function(&self, name: &str) -> Option<usize> {
        self.functions.iter().position(|f| f.name == name)
    }
}

// ---------------------------------------------------------------------------
// Settling the names
// ---------------------------------------------------------------------------

struct Compiler<'t> {
    tree: &'t Tree,
    fixed: &'t [(&'static str, f64)],
    scopes: Vec<HashMap<String, usize>>,
    /// Inside a function: the first scope that is its own.
    locals: Option<usize>,
    globals: usize,
    count: usize,
    most: usize,
    nodes: usize,
    apart: Vec<String>,
}

type Compiled<T> = Result<T, Oops>;

impl Compiler<'_> {
    fn declare(&mut self, name: &str, line: u32) -> Compiled<Place> {
        let (s, place) = if self.locals.is_some() {
            let s = self.count;
            self.count += 1;
            self.most = self.most.max(self.count);
            if self.count > MAX_NAMES {
                return Err(Oops::new("Too many names", line));
            }
            (s, Place::Local(s))
        } else {
            self.globals += 1;
            (self.globals - 1, Place::Global(self.globals - 1))
        };
        self.scopes
            .last_mut()
            .expect("a scope is open")
            .insert(name.to_string(), s);
        Ok(place)
    }

    fn find(&self, name: &str, line: u32) -> Compiled<Place> {
        let own = self.locals.unwrap_or(self.scopes.len());
        for (i, scope) in self.scopes.iter().enumerate().rev() {
            if let Some(&s) = scope.get(name) {
                return Ok(if i >= own {
                    Place::Local(s)
                } else {
                    Place::Global(s)
                });
            }
        }
        if let Some((_, v)) = self.fixed.iter().find(|(n, _)| *n == name) {
            return Ok(Place::Fixed(*v));
        }
        let shown: String = name.chars().take(24).collect();
        Err(Oops::new(format!("\"{shown}\" has no value yet"), line))
    }

    fn settable(place: Place, line: u32) -> Compiled<Place> {
        match place {
            Place::Fixed(_) => Err(Oops::new("That name is fixed", line)),
            other => Ok(other),
        }
    }

    fn bind(&mut self, names: &Names, line: u32) -> Compiled<Bind> {
        Ok(match names {
            Names::One(n) => Bind::One(self.declare(n, line)?),
            Names::Each(l) => Bind::Each(
                l.iter()
                    .map(|n| self.declare(n, line))
                    .collect::<Compiled<_>>()?,
                line,
            ),
        })
    }

    fn two(&mut self, a: &Expr, b: &Expr) -> Compiled<Box<[Ex; 2]>> {
        Ok(Box::new([self.ex(a)?, self.ex(b)?]))
    }

    fn all(&mut self, l: &[Rc<Expr>]) -> Compiled<Vec<Ex>> {
        l.iter().map(|e| self.ex(e)).collect()
    }

    fn ex(&mut self, e: &Expr) -> Compiled<Ex> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(Oops::new("The program is too tangled", 0));
        }
        Ok(match e {
            Expr::Num(n) => Ex::Num(*n),
            Expr::Name(n, line) => match self.find(n, *line)? {
                Place::Fixed(v) => Ex::Num(v),
                place => Ex::Read(place),
            },
            Expr::List(l, line) => Ex::List(self.all(l)?, *line),
            Expr::Neg(a, line) => Ex::Neg(Box::new(self.ex(a)?), *line),
            Expr::Not(a) => Ex::Not(Box::new(self.ex(a)?)),
            Expr::If(a, b, c) => Ex::If(Box::new([self.ex(a)?, self.ex(b)?, self.ex(c)?])),
            Expr::Both(a, b) => Ex::Both(self.two(a, b)?),
            Expr::Either(a, b) => Ex::Either(self.two(a, b)?),
            Expr::Length(a, line) => Ex::Length(Box::new(self.ex(a)?), *line),
            Expr::Item(a, i, line) => Ex::Item(self.two(a, i)?, *line),
            Expr::Push(a, v, line) => Ex::Push(self.two(a, v)?, *line),
            Expr::Pair(sign, a, b, line) => Ex::Pair(*sign, self.two(a, b)?, *line),
            Expr::Set {
                target,
                value,
                old,
                line,
            } => {
                let v = self.ex(value)?;
                match &**target {
                    Expr::Item(a, i, _) => {
                        Ex::SetItem(Box::new([self.ex(a)?, self.ex(i)?, v]), *old, *line)
                    }
                    Expr::Name(n, _) => {
                        let place = Self::settable(self.find(n, *line)?, *line)?;
                        Ex::SetName(place, Box::new(v), *old)
                    }
                    _ => return Err(Oops::new("Only a name or a list item can be set", *line)),
                }
            }
            Expr::Call(name, l, line) => {
                let l = self.all(l)?;
                if let Some(i) = self.tree.functions.iter().position(|f| f.name == *name) {
                    return Ok(Ex::Call(i, l, *line));
                }
                let Some((_, api, cost)) = API.iter().find(|(n, ..)| n == name) else {
                    let shown: String = name.chars().take(24).collect();
                    return Err(Oops::new(
                        format!("There is no command called {shown}"),
                        *line,
                    ));
                };
                Ex::Command(*api, *cost, l, *line)
            }
        })
    }

    /// An expression and what a statement of it costs: long sums cost more
    /// steps, so none is free.
    fn priced(&mut self, e: &Expr) -> Compiled<(Ex, i64)> {
        let before = self.nodes;
        let ex = self.ex(e)?;
        Ok((ex, 1 + ((self.nodes - before) >> 2) as i64))
    }

    fn scoped<T>(&mut self, f: impl FnOnce(&mut Self) -> Compiled<T>) -> Compiled<T> {
        self.scopes.push(HashMap::new());
        let count = self.count;
        let r = f(self)?;
        if self.locals.is_some() {
            self.count = count;
        }
        self.scopes.pop();
        Ok(r)
    }

    fn run(&mut self, l: &[Stmt]) -> Compiled<St> {
        Ok(St::Run(
            l.iter().map(|s| self.st(s)).collect::<Compiled<_>>()?,
        ))
    }

    fn st(&mut self, s: &Stmt) -> Compiled<St> {
        Ok(match s {
            Stmt::Block(l) => return self.scoped(|c| c.run(l)),
            Stmt::Many(l) => return self.run(l),
            Stmt::Let(names, e, line) => {
                let (e, price) = self.priced(e)?;
                St::Let(self.bind(names, *line)?, e, price, *line)
            }
            Stmt::Do(e, line) => {
                let (e, price) = self.priced(e)?;
                St::Do(e, price, *line)
            }
            Stmt::When(test, then, other, line) => {
                let (test, price) = self.priced(test)?;
                let then = Box::new(self.st(then)?);
                let other = match other {
                    Some(o) => Some(Box::new(self.st(o)?)),
                    None => None,
                };
                St::When(test, price, then, other, *line)
            }
            Stmt::Loop {
                first,
                test,
                step,
                body,
                line,
            } => {
                return self.scoped(|c| {
                    let first = match first {
                        Some(f) => Some(Box::new(c.st(f)?)),
                        None => None,
                    };
                    let (test, price) = match test {
                        Some(t) => {
                            let (t, p) = c.priced(t)?;
                            (Some(t), p)
                        }
                        None => (None, 1),
                    };
                    let step = match step {
                        Some(s) => Some(Box::new(c.st(s)?)),
                        None => None,
                    };
                    Ok(St::Loop {
                        first,
                        test,
                        price,
                        step,
                        body: Box::new(c.st(body)?),
                        line: *line,
                    })
                });
            }
            Stmt::Each(names, over, body, line) => {
                return self.scoped(|c| {
                    let over = c.ex(over)?;
                    let names = c.bind(names, *line)?;
                    Ok(St::Each(names, over, Box::new(c.st(body)?), *line))
                });
            }
            Stmt::Return(e, line) => match e {
                Some(e) => {
                    let (e, price) = self.priced(e)?;
                    St::Return(Some(e), price, *line)
                }
                None => St::Return(None, 1, *line),
            },
            Stmt::Break => St::Break,
            Stmt::Continue => St::Continue,
            Stmt::Mark(m) => St::Mark(*m),
            Stmt::Apart(name, body, line) => {
                let body = Box::new(self.st(body)?);
                let i = self.apart.iter().position(|n| n == name);
                let i = i.unwrap_or_else(|| {
                    self.apart.push(name.clone());
                    self.apart.len() - 1
                });
                St::Apart(i, body, *line)
            }
        })
    }
}

/// Settle a tree's names. `fixed` are the core's own (`PI`, `SEA`, …).
pub fn compile(tree: &Tree, fixed: &[(&'static str, f64)]) -> Result<Program, Oops> {
    let mut c = Compiler {
        tree,
        fixed,
        scopes: vec![HashMap::new()],
        locals: None,
        globals: 0,
        count: 0,
        most: 0,
        nodes: 0,
        apart: Vec::new(),
    };
    // Top-level names first, so functions can use them.
    let main = c.run(&tree.body)?;
    let mut functions = Vec::new();
    for f in &tree.functions {
        c.locals = Some(c.scopes.len());
        c.count = 0;
        c.most = 0;
        c.scopes.push(HashMap::new());
        let mut params = Vec::new();
        for (name, default) in &f.params {
            let default = match default {
                Some(d) => Some(c.ex(d)?),
                None => None,
            };
            let Place::Local(s) = c.declare(name, 0)? else {
                unreachable!("a parameter is a function's own")
            };
            params.push((s, default));
        }
        let body = c.st(&f.body)?;
        c.scopes.pop();
        c.locals = None;
        functions.push(Function {
            name: f.name.clone(),
            params,
            body,
            size: c.most,
        });
    }
    Ok(Program {
        main,
        functions,
        globals: c.globals,
        apart: c.apart,
    })
}

// ---------------------------------------------------------------------------
// Running
// ---------------------------------------------------------------------------

/// How a statement ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    On,
    Break,
    Continue,
    Return,
}

pub struct Machine<'p> {
    program: &'p Program,
    pub site: Site,
    globals: Vec<Value>,
    /// Every list the program made, kept until the world is built: a list of
    /// lists a hundred thousand deep then frees in one sweep.
    lists: Vec<Vec<Value>>,
    depth: u32,
    returned: Value,
}

type Ran<T> = Result<T, Oops>;

/// Dividing by zero gives 0, never NaN or infinity.
fn finite(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

fn nonzero(v: Value) -> bool {
    !matches!(v, Value::Num(n) if n == 0.0)
}

fn number(v: Value, line: u32) -> Ran<f64> {
    match v {
        Value::Num(n) => Ok(n),
        Value::List(_) => Err(Oops::new("A list was used as a number", line)),
    }
}

fn truth(b: bool) -> f64 {
    if b { 1.0 } else { 0.0 }
}

fn work_out(sign: Sign, x: f64, y: f64) -> f64 {
    // A shift's distance is its low five bits, as JavaScript has it.
    let by = || to_i32(y) as u32 & 31;
    match sign {
        Sign::Add => finite(x + y),
        Sign::Sub => finite(x - y),
        Sign::Mul => finite(x * y),
        Sign::Div => {
            if y == 0.0 {
                0.0
            } else {
                finite(x / y)
            }
        }
        Sign::Rem => {
            if y == 0.0 {
                return 0.0;
            }
            let q = x / y;
            finite(x - y * (if q < 0.0 { -(-q).floor() } else { q.floor() }))
        }
        Sign::Pow => finite(pow(x, y)),
        Sign::Less => truth(x < y),
        Sign::More => truth(x > y),
        Sign::AtMost => truth(x <= y),
        Sign::AtLeast => truth(x >= y),
        Sign::Same => truth(x == y),
        Sign::Differs => truth(x != y),
        Sign::And => f64::from(to_i32(x) & to_i32(y)),
        Sign::Or => f64::from(to_i32(x) | to_i32(y)),
        Sign::Xor => f64::from(to_i32(x) ^ to_i32(y)),
        Sign::Left => f64::from(to_i32(x) << by()),
        Sign::Right => f64::from(to_i32(x) >> by()),
    }
}

impl<'p> Machine<'p> {
    pub fn new(program: &'p Program, site: Site) -> Self {
        Self {
            program,
            site,
            globals: vec![ZERO; program.globals],
            lists: Vec::new(),
            depth: 0,
            returned: ZERO,
        }
    }

    /// Forget how deep a stopped program was.
    pub fn reset(&mut self) {
        self.depth = 0;
    }

    /// Run the program's own lines, top to bottom.
    pub fn main(&mut self) -> Ran<()> {
        let program = self.program;
        self.st(&program.main, &mut []).map(|_| ())
    }

    /// Call one of its functions with numbers.
    pub fn call(&mut self, function: usize, args: &[f64]) -> Ran<Option<f64>> {
        let args = args.iter().map(|&n| Value::Num(n)).collect();
        Ok(match self.enter(function, args, 0)? {
            Value::Num(n) => Some(n),
            Value::List(_) => None,
        })
    }

    fn new_list(&mut self, items: Vec<Value>) -> Value {
        self.lists.push(items);
        Value::List(self.lists.len() as u32 - 1)
    }

    fn enter(&mut self, function: usize, args: Vec<Value>, line: u32) -> Ran<Value> {
        self.site.spend(2, line)?;
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.depth = 0;
            return Err(Oops::new("Functions call each other too deeply", line));
        }
        let program = self.program;
        let f = &program.functions[function];
        if self.depth == 1 {
            self.site.begin_group(&f.name);
        }
        let mut frame = vec![ZERO; f.size];
        for (i, (slot, default)) in f.params.iter().enumerate() {
            frame[*slot] = match (args.get(i), default) {
                (Some(v), _) => *v,
                (None, Some(d)) => self.ex(d, &mut frame)?,
                (None, None) => ZERO,
            };
        }
        self.returned = ZERO;
        let flow = self.st(&f.body, &mut frame)?;
        let out = if flow == Flow::Return {
            self.returned
        } else {
            ZERO
        };
        self.depth -= 1;
        if self.depth == 0 {
            self.site.end_group();
        }
        self.returned = ZERO;
        Ok(out)
    }

    fn read(&self, place: Place, frame: &[Value]) -> Value {
        match place {
            Place::Fixed(v) => Value::Num(v),
            Place::Local(s) => frame[s],
            Place::Global(s) => self.globals[s],
        }
    }

    fn write(&mut self, place: Place, v: Value, frame: &mut [Value]) {
        match place {
            Place::Fixed(_) => {}
            Place::Local(s) => frame[s] = v,
            Place::Global(s) => self.globals[s] = v,
        }
    }

    fn bind(&mut self, bind: &Bind, v: Value, frame: &mut [Value]) -> Ran<()> {
        match bind {
            Bind::One(place) => self.write(*place, v, frame),
            Bind::Each(places, line) => {
                let Value::List(l) = v else {
                    return Err(Oops::new("Expected a list", *line));
                };
                for (i, place) in places.iter().enumerate() {
                    let item = self.lists[l as usize].get(i).copied().unwrap_or(ZERO);
                    self.write(*place, item, frame);
                }
            }
        }
        Ok(())
    }

    fn ex(&mut self, e: &Ex, frame: &mut [Value]) -> Ran<Value> {
        Ok(match e {
            Ex::Num(n) => Value::Num(*n),
            Ex::Read(place) => self.read(*place, frame),
            Ex::Pair(sign, two, line) => {
                let x = self.ex(&two[0], frame)?;
                let y = self.ex(&two[1], frame)?;
                Value::Num(work_out(*sign, number(x, *line)?, number(y, *line)?))
            }
            Ex::Command(api, cost, l, line) => {
                let mut args = Args::default();
                for a in l {
                    let v = self.ex(a, frame)?;
                    if *api != Api::Pick {
                        number(v, *line)?;
                    }
                    args.push(v);
                }
                self.site.spend(*cost, *line)?;
                self.site.line = *line;
                if *api == Api::Pick {
                    return Ok(self.pick(args.all()));
                }
                Value::Num(finite(self.site.command(*api, &args.numbers())?))
            }
            Ex::Call(function, l, line) => {
                let mut args = Vec::with_capacity(l.len());
                for a in l {
                    args.push(self.ex(a, frame)?);
                }
                self.enter(*function, args, *line)?
            }
            Ex::List(l, line) => {
                self.site.spend(1 + l.len() as i64, *line)?;
                let mut items = Vec::with_capacity(l.len());
                for a in l {
                    items.push(self.ex(a, frame)?);
                }
                self.new_list(items)
            }
            Ex::Neg(a, line) => Value::Num(-number(self.ex(a, frame)?, *line)?),
            Ex::Not(a) => Value::Num(truth(!nonzero(self.ex(a, frame)?))),
            Ex::If(three) => {
                if nonzero(self.ex(&three[0], frame)?) {
                    self.ex(&three[1], frame)?
                } else {
                    self.ex(&three[2], frame)?
                }
            }
            Ex::Both(two) => {
                if nonzero(self.ex(&two[0], frame)?) {
                    self.ex(&two[1], frame)?
                } else {
                    ZERO
                }
            }
            Ex::Either(two) => {
                let v = self.ex(&two[0], frame)?;
                if nonzero(v) {
                    v
                } else {
                    self.ex(&two[1], frame)?
                }
            }
            Ex::Length(a, line) => match self.ex(a, frame)? {
                Value::List(l) => Value::Num(self.lists[l as usize].len() as f64),
                Value::Num(_) => return Err(Oops::new("Only a list has a length", *line)),
            },
            Ex::Item(two, line) => {
                let v = self.ex(&two[0], frame)?;
                let k = number(self.ex(&two[1], frame)?, *line)?.floor();
                let Value::List(l) = v else {
                    return Err(Oops::new("Only a list has items", *line));
                };
                let l = &self.lists[l as usize];
                if k >= 0.0 && k < l.len() as f64 {
                    l[k as usize]
                } else {
                    ZERO
                }
            }
            Ex::Push(two, line) => {
                let Value::List(l) = self.ex(&two[0], frame)? else {
                    return Err(Oops::new("Only a list can grow", *line));
                };
                if self.lists[l as usize].len() >= MAX_LIST {
                    return Err(Oops::new("A list is too long", *line));
                }
                self.site.spend(1, *line)?;
                let v = self.ex(&two[1], frame)?;
                self.lists[l as usize].push(v);
                Value::Num(self.lists[l as usize].len() as f64)
            }
            Ex::SetName(place, v, old) => {
                let before = self.read(*place, frame);
                let v = self.ex(v, frame)?;
                self.write(*place, v, frame);
                if *old { before } else { v }
            }
            Ex::SetItem(three, old, line) => {
                let list = self.ex(&three[0], frame)?;
                let k = number(self.ex(&three[1], frame)?, *line)?.floor();
                let Value::List(l) = list else {
                    return Err(Oops::new("Only a list has items", *line));
                };
                let l = l as usize;
                if !(k >= 0.0 && k <= self.lists[l].len() as f64 && k < MAX_LIST as f64) {
                    return Err(Oops::new(format!("Item {k} is outside the list"), *line));
                }
                let k = k as usize;
                let before = self.lists[l].get(k).copied().unwrap_or(ZERO);
                let v = self.ex(&three[2], frame)?;
                if matches!(v, Value::List(m) if m as usize == l) {
                    return Err(Oops::new("A list cannot hold itself", *line));
                }
                let items = &mut self.lists[l];
                if k < items.len() {
                    items[k] = v;
                } else {
                    items.push(v);
                }
                if *old { before } else { v }
            }
        })
    }

    /// One of its values, or one of its only value's items.
    fn pick(&mut self, args: &[Value]) -> Value {
        let from: &[Value] = match args {
            [Value::List(l)] => &self.lists[*l as usize],
            all => all,
        };
        if from.is_empty() {
            return ZERO;
        }
        match from[self.site.random.here().pick(from.len())] {
            Value::Num(n) => Value::Num(finite(n)),
            list => list,
        }
    }

    fn st(&mut self, s: &St, frame: &mut [Value]) -> Ran<Flow> {
        match s {
            St::Run(l) => {
                for s in l {
                    let flow = self.st(s, frame)?;
                    if flow != Flow::On {
                        return Ok(flow);
                    }
                }
            }
            St::Let(bind, e, price, line) => {
                self.site.spend(*price, *line)?;
                let v = self.ex(e, frame)?;
                self.bind(bind, v, frame)?;
            }
            St::Do(e, price, line) => {
                self.site.spend(*price, *line)?;
                self.ex(e, frame)?;
            }
            St::When(test, price, then, other, line) => {
                self.site.spend(*price, *line)?;
                if nonzero(self.ex(test, frame)?) {
                    return self.st(then, frame);
                }
                if let Some(other) = other {
                    return self.st(other, frame);
                }
            }
            St::Loop {
                first,
                test,
                price,
                step,
                body,
                line,
            } => {
                if let Some(first) = first {
                    self.st(first, frame)?;
                }
                loop {
                    if let Some(test) = test
                        && !nonzero(self.ex(test, frame)?)
                    {
                        break;
                    }
                    self.site.spend(*price, *line)?;
                    match self.st(body, frame)? {
                        Flow::Break => break,
                        Flow::Return => return Ok(Flow::Return),
                        Flow::On | Flow::Continue => {}
                    }
                    if let Some(step) = step {
                        self.st(step, frame)?;
                    }
                }
            }
            St::Each(bind, over, body, line) => {
                let Value::List(l) = self.ex(over, frame)? else {
                    return Err(Oops::new("Expected a list", *line));
                };
                let mut i = 0;
                // The list can grow while it is walked.
                while i < self.lists[l as usize].len() {
                    self.site.spend(1, *line)?;
                    let item = self.lists[l as usize][i];
                    self.bind(bind, item, frame)?;
                    match self.st(body, frame)? {
                        Flow::Break => break,
                        Flow::Return => return Ok(Flow::Return),
                        Flow::On | Flow::Continue => {}
                    }
                    i += 1;
                }
            }
            St::Mark(m) => {
                let dice = self.site.random.here();
                // The top lines run twice: once before `land()`, for the
                // names it reads, and once to build.
                if self.site.phase == Phase::Build {
                    dice.at(m.from, m.then);
                } else {
                    dice.at(m.before_land, None);
                }
            }
            St::Apart(i, body, line) => {
                self.site.spend(1, *line)?;
                let was = self.site.random.enter(*i, &self.program.apart[*i]);
                let flow = self.st(body, frame)?;
                self.site.random.leave(was);
                return Ok(flow);
            }
            St::Return(e, price, line) => {
                self.site.spend(*price, *line)?;
                let v = match e {
                    Some(e) => self.ex(e, frame)?,
                    None => ZERO,
                };
                self.returned = v;
                return Ok(Flow::Return);
            }
            St::Break => return Ok(Flow::Break),
            St::Continue => return Ok(Flow::Continue),
        }
        Ok(Flow::On)
    }
}

/// A command's values, without a trip to the heap: a call holds 16 at most.
struct Args {
    v: [Value; 16],
    n: usize,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            v: [ZERO; 16],
            n: 0,
        }
    }
}

impl Args {
    fn push(&mut self, v: Value) {
        self.v[self.n] = v;
        self.n += 1;
    }
    fn all(&self) -> &[Value] {
        &self.v[..self.n]
    }
    fn numbers(&self) -> Numbers {
        let mut v = [f64::NAN; 16];
        for (to, from) in v.iter_mut().zip(self.all()) {
            if let Value::Num(n) = from {
                *to = *n;
            }
        }
        Numbers { v, n: self.n }
    }
}

/// The numbers a command was called with. One left out reads as NaN, which
/// spreads as JavaScript's `undefined` does in a sum, or as what the command
/// takes when it is not given.
pub struct Numbers {
    v: [f64; 16],
    n: usize,
}

impl Numbers {
    pub fn at(&self, i: usize) -> f64 {
        self.v[i]
    }
    pub fn or(&self, i: usize, default: f64) -> f64 {
        if i < self.n { self.v[i] } else { default }
    }
    pub fn given(&self, i: usize) -> bool {
        i < self.n
    }
    pub fn all(&self) -> &[f64] {
        &self.v[..self.n]
    }
}

/// `PI` and its like, for every program.
pub fn fixed(sea: f64) -> [(&'static str, f64); 4] {
    [
        ("PI", maths::PI),
        ("TAU", maths::TAU),
        ("SEA", sea),
        ("EDGE", 180.0),
    ]
}
