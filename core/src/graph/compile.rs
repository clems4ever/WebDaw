//! Tiny bounded expression language. Names are wires, not mutable variables.
//! Only the compiler handles strings; the audio thread runs indexed operations.
use std::f64::consts::{PI, TAU};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Op {
    Number(f64),
    Wire(usize),
    Macro(usize),
    Time,
    Rate,
    Bpm,
    Hz,
    Note,
    Vel,
    Gate,
    Input,
    Key,
    Channel,
    Add,
    Sub,
    Mul,
    Div,
    Neg,
    Sin,
    Cos,
    Exp,
    Abs,
    Tanh,
    Sqrt,
    Pow,
    Min,
    Max,
    Mix,
    Osc,
    Saw,
    Square,
    Tri,
    Phase,
    Noise,
    Take,
    Prev,
    Lp,
    Hp,
    Bp,
}
use Op::*;

impl Op {
    pub fn stateful(self) -> bool {
        matches!(self, Osc | Saw | Square | Tri | Phase | Noise | Take | Prev | Lp | Hp | Bp)
    }
}

fn symbol(name: &str) -> Option<Op> {
    Some(match name {
        "t" => Time,
        "sr" => Rate,
        "bpm" => Bpm,
        "hz" => Hz,
        "note" => Note,
        "vel" => Vel,
        "gate" => Gate,
        "input" => Input,
        "key" => Key,
        "ch" => Channel,
        "pi" => Number(PI),
        "tau" => Number(TAU),
        "m1" => Macro(0),
        "m2" => Macro(1),
        "m3" => Macro(2),
        "m4" => Macro(3),
        _ => return None,
    })
}

fn function(name: &str) -> Option<(Op, usize)> {
    Some(match name {
        "sin" => (Sin, 1),
        "cos" => (Cos, 1),
        "exp" => (Exp, 1),
        "abs" => (Abs, 1),
        "tanh" => (Tanh, 1),
        "sqrt" => (Sqrt, 1),
        "pow" => (Pow, 2),
        "min" => (Min, 2),
        "max" => (Max, 2),
        "mix" => (Mix, 3),
        "osc" => (Osc, 1),
        "saw" => (Saw, 1),
        "square" => (Square, 1),
        "tri" => (Tri, 1),
        "phase" => (Phase, 1),
        "noise" => (Noise, 0),
        "take" => (Take, 1),
        "prev" => (Prev, 1),
        "lp" => (Lp, 3),
        "hp" => (Hp, 3),
        "bp" => (Bp, 3),
        _ => return None,
    })
}

pub(super) struct Node {
    pub name: String,
    pub ops: Vec<Op>,
    pub noise_seed: u64,
}

struct Parser<'a> {
    rest: &'a str,
    names: &'a [&'a str],
    ops: Vec<Op>,
    effect: bool,
}

fn ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

impl Parser<'_> {
    fn peek(&mut self) -> Option<char> {
        self.rest = self.rest.trim_start();
        self.rest.chars().next()
    }
    fn take(&mut self, c: char) -> bool {
        if self.peek() != Some(c) {
            return false;
        }
        self.rest = &self.rest[1..];
        true
    }
    fn expect(&mut self, c: char) -> Result<(), String> {
        if self.take(c) {
            Ok(())
        } else {
            Err(format!("expected '{c}' before {:?}", self.rest))
        }
    }
    fn expr(&mut self, precedence: u8, depth: usize) -> Result<(), String> {
        if depth > 24 {
            return Err("expression too deeply nested".into());
        }
        let c = self.peek().ok_or("expected an expression")?;
        if self.take('(') {
            self.expr(0, depth + 1)?;
            self.expect(')')?;
        } else if self.take('-') {
            self.expr(3, depth + 1)?;
            self.ops.push(Neg);
        } else if c.is_ascii_digit() || c == '.' {
            let end = self.rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(self.rest.len());
            let num = self.rest[..end].parse::<f64>().ok().filter(|n| n.is_finite()).ok_or("invalid number")?;
            self.ops.push(Number(num));
            self.rest = &self.rest[end..];
        } else if ident(c) {
            let n = self.rest.find(|c| !ident(c)).unwrap_or(self.rest.len());
            let name = &self.rest[..n];
            self.rest = &self.rest[n..];
            if self.take('(') {
                let (op, count) = function(name).ok_or_else(|| format!("unknown function {name}"))?;
                if self.effect && op == Take {
                    return Err("take is only available in graph instruments".into());
                }
                for i in 0..count {
                    if i != 0 {
                        self.expect(',')?;
                    }
                    self.expr(0, depth + 1)?;
                }
                self.expect(')')?;
                self.ops.push(op);
            } else if let Some(op) = symbol(name) {
                if (self.effect && matches!(op, Hz | Note | Vel | Gate)) || (!self.effect && matches!(op, Input | Key | Channel)) {
                    return Err(format!("{name} is only available in {}", if self.effect { "graph" } else { "graph_fx" }));
                }
                self.ops.push(op);
            } else {
                let i = self.names.iter().position(|&s| s == name).ok_or_else(|| format!("unknown signal {name}"))?;
                self.ops.push(Wire(i));
            }
        } else {
            return Err(format!("unexpected '{c}'"));
        }
        loop {
            let (op, p) = match self.peek() {
                Some('+') => (Add, 1),
                Some('-') => (Sub, 1),
                Some('*') => (Mul, 2),
                Some('/') => (Div, 2),
                _ => break,
            };
            if p < precedence {
                break;
            }
            self.rest = &self.rest[1..];
            self.expr(p + 1, depth + 1)?;
            self.ops.push(op);
        }
        Ok(())
    }
}

pub const MAX_OPS: usize = 96;
pub(super) fn compile(code: &str, effect: bool) -> Result<Vec<Node>, String> {
    if code.len() > 16384 {
        return Err("graph program exceeds 16 KiB".into());
    }
    let mut names = vec![];
    let mut lines = vec![];
    for (i, s) in code.lines().enumerate() {
        let line = i + 1;
        let s = s.split('#').next().unwrap().trim();
        if s.is_empty() {
            continue;
        }
        let (lhs, rhs) = s.split_once('=').ok_or_else(|| format!("line {line}: expected name = expression"))?;
        let name = lhs.trim();
        if name.is_empty()
            || name.len() > 40
            || name.as_bytes()[0].is_ascii_digit()
            || !name.chars().all(ident)
            || symbol(name).is_some()
            || function(name).is_some()
        {
            return Err(format!("line {line}: invalid or reserved signal name {name:?}"));
        }
        if names.contains(&name) {
            return Err(format!("line {line}: duplicate signal {name}"));
        }
        if names.len() >= 32 {
            return Err("maximum 32 signals per graph".into());
        }
        names.push(name);
        lines.push((line, rhs));
    }
    let output = names.iter().position(|n| *n == "out").ok_or("graph needs an 'out = ...' line")?;
    let mut raw = Vec::new();
    let mut cost = 0;
    for (line, rest) in lines {
        let mut p = Parser { rest, names: &names, ops: vec![], effect };
        p.expr(0, 0).map_err(|e| format!("line {line}: {e}"))?;
        if p.peek().is_some() {
            return Err(format!("line {line}: unexpected {:?}", p.rest));
        }
        cost += p.ops.len();
        if p.ops.len() > MAX_OPS || cost > 384 {
            return Err(format!("line {line}: expression budget exceeded (96 operations per line, 384 per graph)"));
        }
        raw.push(p.ops);
    }
    // Topologically order the whole patch, not just the audible subset. A broken
    // disconnected wire is still an error. Re-index before dropping unused taps.
    let mut order = vec![];
    while order.len() < names.len() {
        let ready = (0..names.len()).find(|i| {
            !order.contains(i)
                && raw[*i].iter().all(|op| match op {
                    Wire(j) => order.contains(j),
                    _ => true,
                })
        });
        match ready {
            Some(i) => order.push(i),
            None => {
                return Err(format!(
                    "graph cycle: blocked signals {}",
                    names.iter().enumerate().filter(|(i, _)| !order.contains(i)).map(|(_, n)| *n).collect::<Vec<_>>().join(", ")
                ))
            }
        }
    }
    let mut used = vec![false; names.len()];
    used[output] = true;
    for &i in order.iter().rev() {
        if used[i] {
            for op in &raw[i] {
                if let Wire(j) = *op {
                    used[j] = true;
                }
            }
        }
    }
    let mut slot = vec![0; names.len()];
    let mut nodes = vec![];
    for i in order.into_iter().filter(|&i| used[i]) {
        let mut ops = std::mem::take(&mut raw[i]);
        for op in &mut ops {
            if let Wire(j) = op {
                *j = slot[*j];
            }
        }
        slot[i] = nodes.len();
        // Each noise wire is independent, and its seed survives graph reordering.
        let noise_seed = u64::from_le_bytes(blake3::hash(names[i].as_bytes()).as_bytes()[..8].try_into().unwrap());
        nodes.push(Node { name: names[i].to_owned(), ops, noise_seed });
    }
    Ok(nodes)
}
