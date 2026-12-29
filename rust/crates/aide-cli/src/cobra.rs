//! The command line as cobra and pflag read it, for `aide` and `aided`: the
//! same commands found, the same flags, the same errors and the same help
//! text (cobra's default template, pflag's flag usages), and what shell
//! completion asks (`__complete`).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use aide_base::goquote::quote;

use crate::godur;

/// A flag's type, as pflag names it in help.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Str,
    /// A repeatable string flag (pflag's StringArray).
    Array,
    Int,
    U32,
    U64,
    Dur,
}

/// A flag.
#[derive(Clone, Debug)]
pub struct Flag {
    pub name: &'static str,
    pub short: Option<char>,
    pub kind: Kind,
    pub default: Cow<'static, str>,
    pub usage: &'static str,
    pub hidden: bool,
    pub required: bool,
    pub deprecated: Option<&'static str>,
}

impl Flag {
    pub fn new(name: &'static str, kind: Kind, default: impl Into<Cow<'static, str>>, usage: &'static str) -> Flag {
        Flag { default: default.into(), ..Flag::of(name, kind, "", usage) }
    }

    /// The same, for a static table.
    pub const fn of(name: &'static str, kind: Kind, default: &'static str, usage: &'static str) -> Flag {
        Flag {
            name,
            short: None,
            kind,
            default: Cow::Borrowed(default),
            usage,
            hidden: false,
            required: false,
            deprecated: None,
        }
    }

    pub fn bool(name: &'static str, usage: &'static str) -> Flag {
        Flag::new(name, Kind::Bool, "false", usage)
    }

    pub fn str(name: &'static str, default: impl Into<Cow<'static, str>>, usage: &'static str) -> Flag {
        Flag::new(name, Kind::Str, default, usage)
    }

    pub fn int(name: &'static str, usage: &'static str) -> Flag {
        Flag::new(name, Kind::Int, "0", usage)
    }

    pub fn dur(name: &'static str, usage: &'static str) -> Flag {
        Flag::new(name, Kind::Dur, "0s", usage)
    }

    pub const fn short(mut self, c: char) -> Flag {
        self.short = Some(c);
        self
    }

    pub const fn hidden(mut self) -> Flag {
        self.hidden = true;
        self
    }

    pub const fn required(mut self) -> Flag {
        self.required = true;
        self
    }

    pub const fn deprecated(mut self, why: &'static str) -> Flag {
        self.deprecated = Some(why);
        self.hidden = true;
        self
    }

    fn zero(&self) -> bool {
        match self.kind {
            Kind::Bool => self.default == "false",
            Kind::Str => self.default.is_empty(),
            Kind::Array => self.default == "[]" || self.default.is_empty(),
            Kind::Int | Kind::U32 | Kind::U64 => self.default == "0",
            Kind::Dur => self.default == "0s" || self.default == "0",
        }
    }

    /// UnquoteUsage: what the flag takes, as its usage names it between
    /// backquotes or else its type, and the usage without the backquotes.
    fn unquoted(&self) -> (String, String) {
        let mut parts = self.usage.splitn(3, '`');
        if let (Some(a), Some(name), Some(b)) = (parts.next(), parts.next(), parts.next()) {
            return (name.into(), format!("{a}{name}{b}"));
        }
        let name = match self.kind {
            Kind::Bool => "",
            Kind::Str => "string",
            Kind::Array => "stringArray",
            Kind::Int => "int",
            Kind::U32 => "uint32",
            Kind::U64 => "uint",
            Kind::Dur => "duration",
        };
        (name.into(), self.usage.into())
    }

    /// pflag's check of a value given.
    fn check(&self, v: &str) -> Result<(), String> {
        let r = match self.kind {
            Kind::Str | Kind::Array => Ok(()),
            Kind::Bool => parse_bool(v)
                .map(|_| ())
                .ok_or_else(|| format!("strconv.ParseBool: parsing {}: invalid syntax", quote(v))),
            Kind::Int => parse_int(v, true, 64).map(|_| ()),
            Kind::U32 => parse_int(v, false, 32).map(|_| ()),
            Kind::U64 => parse_int(v, false, 64).map(|_| ()),
            Kind::Dur => godur::parse(v).map(|_| ()),
        };
        r.map_err(|why| {
            let spelled = match self.short {
                Some(c) => format!("-{c}, --{}", self.name),
                None => format!("--{}", self.name),
            };
            format!("invalid argument {} for {} flag: {why}", quote(v), quote(&spelled))
        })
    }

    /// What the next word is not needed for (pflag's NoOptDefVal).
    fn alone(&self) -> bool {
        self.kind == Kind::Bool
    }
}

/// strconv.ParseBool.
fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

/// strconv.ParseUint(s, 0, bits) / ParseInt(s, 0, bits).
fn parse_int(s: &str, signed: bool, bits: u32) -> Result<i128, String> {
    let func = if signed { "ParseInt" } else { "ParseUint" };
    let syntax = || format!("strconv.{func}: parsing {}: invalid syntax", quote(s));
    let range = || format!("strconv.{func}: parsing {}: value out of range", quote(s));
    let (neg, body) = match s.as_bytes().first() {
        Some(b'-') if signed => (true, &s[1..]),
        Some(b'+') if signed => (false, &s[1..]),
        _ => (false, s),
    };
    let (base, digits) = if let Some(r) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        (16, r)
    } else if let Some(r) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B")) {
        (2, r)
    } else if let Some(r) = body.strip_prefix("0o").or_else(|| body.strip_prefix("0O")) {
        (8, r)
    } else if body.len() > 1 && body.starts_with('0') {
        (8, &body[1..])
    } else {
        (10, body)
    };
    if !underscores_ok(body) {
        return Err(syntax());
    }
    let digits = digits.replace('_', "");
    if digits.is_empty() {
        return Err(syntax());
    }
    let mut v: i128 = 0;
    let mut over = false;
    for c in digits.chars() {
        let d = c.to_digit(base).ok_or_else(syntax)? as i128;
        if !over {
            v = v * base as i128 + d;
            over = v > u64::MAX as i128;
        }
    }
    let v = if neg { -v } else { v };
    let (lo, hi) = if signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) };
    if over || v < lo || v > hi {
        return Err(range());
    }
    Ok(v)
}

/// strconv's underscoreOK: "_" only between digits, or after a base prefix.
fn underscores_ok(s: &str) -> bool {
    if !s.contains('_') {
        return true;
    }
    let b = s.as_bytes();
    let prefixed = b.len() >= 2 && b[0] == b'0' && b"xXbBoO".contains(&b[1]);
    let mut last = if prefixed { b'0' } else { b'^' };
    for &c in &b[if prefixed { 2 } else { 0 }..] {
        if c == b'_' {
            if last != b'0' {
                return false;
            }
            last = b'_';
        } else {
            last = b'0';
        }
    }
    last != b'_'
}

/// What a command takes besides its flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Args {
    /// Anything (cobra's legacy check: the root refuses an unknown command).
    Any,
    None,
    Exact(usize),
    Max(usize),
    Min(usize),
    Range(usize, usize),
}

/// Why a command stopped: an error to print ("Error: …", exit 1), or an
/// exit code it chose, having said what it had to.
#[derive(Debug)]
pub enum Fail {
    Msg(String),
    Exit(i32),
}

impl<E: std::fmt::Display> From<E> for Fail {
    fn from(e: E) -> Fail {
        Fail::Msg(e.to_string())
    }
}

/// A command's run.
pub type Run = Box<dyn Fn(&mut Ctx) -> Result<(), Fail> + Send + Sync>;

/// A command.
pub struct Cmd {
    pub use_: &'static str,
    pub aliases: Vec<&'static str>,
    pub short: &'static str,
    pub long: &'static str,
    pub example: &'static str,
    pub hidden: bool,
    pub args: Args,
    pub flags: Vec<Flag>,
    pub persistent: Vec<Flag>,
    pub subs: Vec<Cmd>,
    pub run: Option<Run>,
    /// `DisableFlagsInUseLine`.
    pub bare_use: bool,
    /// Its arguments are no files, for shell completion (NoFileCompletions).
    pub no_files: bool,
    /// The root's: the frame of the help is in Chinese.
    pub zh: bool,
    /// cobra's own help command.
    help: bool,
}

impl Cmd {
    pub fn new(use_: &'static str, short: &'static str) -> Cmd {
        Cmd {
            use_,
            aliases: Vec::new(),
            short,
            long: "",
            example: "",
            hidden: false,
            args: Args::Any,
            flags: Vec::new(),
            persistent: Vec::new(),
            subs: Vec::new(),
            run: None,
            bare_use: false,
            no_files: false,
            zh: false,
            help: false,
        }
    }

    /// Adds cobra's `help [command]`, which every root has.
    pub fn with_help(self) -> Cmd {
        let long = format!(
            "Help provides help for any command in the application.\nSimply type {} help [path to command] for full details.",
            self.name()
        );
        let mut help = Cmd::new("help [command]", "Help about any command").long(long.leak()).runnable();
        help.help = true;
        self.child(help)
    }

    pub fn long(mut self, s: &'static str) -> Cmd {
        self.long = s;
        self
    }

    pub fn example(mut self, s: &'static str) -> Cmd {
        self.example = s;
        self
    }

    pub fn alias(mut self, a: &'static str) -> Cmd {
        self.aliases.push(a);
        self
    }

    pub fn hidden(mut self) -> Cmd {
        self.hidden = true;
        self
    }

    pub fn args(mut self, a: Args) -> Cmd {
        self.args = a;
        self
    }

    pub fn flag(mut self, f: Flag) -> Cmd {
        self.flags.push(f);
        self
    }

    pub fn persistent(mut self, f: Flag) -> Cmd {
        self.persistent.push(f);
        self
    }

    pub fn child(mut self, c: Cmd) -> Cmd {
        self.subs.push(c);
        self
    }

    pub fn run(mut self, f: impl Fn(&mut Ctx) -> Result<(), Fail> + Send + Sync + 'static) -> Cmd {
        self.run = Some(Box::new(f));
        self
    }

    /// Runs, by whoever resolves it.
    pub fn runnable(self) -> Cmd {
        self.run(|_| Ok(()))
    }

    pub fn name(&self) -> &'static str {
        self.use_.split(' ').next().unwrap_or(self.use_)
    }

    fn find(&self, name: &str) -> Option<&Cmd> {
        self.subs.iter().find(|c| c.name() == name || c.aliases.contains(&name))
    }

    /// `IsAvailableCommand`, which the help command is not.
    fn available(&self) -> bool {
        !self.hidden && !self.help && (self.run.is_some() || self.subs.iter().any(Cmd::available))
    }

    /// The subcommands help and completion list, sorted by name.
    fn listed(&self) -> Vec<&Cmd> {
        let mut v: Vec<&Cmd> = self.subs.iter().filter(|c| c.help || c.available()).collect();
        v.sort_by_key(|c| c.name());
        v
    }
}

/// What a run is given: its arguments, its flags' values, and which were
/// given.
#[derive(Clone, Debug, Default)]
pub struct Ctx {
    pub path: String,
    pub args: Vec<String>,
    /// What to tell besides: a deprecated flag was given.
    pub notices: String,
    values: HashMap<String, Vec<String>>,
    changed: HashSet<String>,
}

impl Ctx {
    /// A context of its own (tests).
    pub fn with(values: &[(&str, &str)]) -> Ctx {
        Ctx {
            path: String::new(),
            args: Vec::new(),
            notices: String::new(),
            values: values.iter().map(|(k, v)| (k.to_string(), vec![v.to_string()])).collect(),
            changed: values.iter().map(|(k, _)| k.to_string()).collect(),
        }
    }

    fn last(&self, name: &str) -> &str {
        self.values.get(name).and_then(|v| v.last()).map(String::as_str).unwrap_or("")
    }

    pub fn str(&self, name: &str) -> String {
        self.last(name).to_string()
    }

    /// A repeatable flag's values.
    pub fn array(&self, name: &str) -> Vec<String> {
        self.values.get(name).cloned().unwrap_or_default()
    }

    pub fn bool(&self, name: &str) -> bool {
        parse_bool(self.last(name)).unwrap_or(false)
    }

    pub fn int(&self, name: &str) -> i64 {
        parse_int(self.last(name), true, 64).unwrap_or(0) as i64
    }

    pub fn uint(&self, name: &str) -> u64 {
        parse_int(self.last(name), false, 64).unwrap_or(0) as u64
    }

    /// A duration in nanoseconds, as Go has it.
    pub fn nanos(&self, name: &str) -> godur::Nanos {
        godur::parse(self.last(name)).unwrap_or(0)
    }

    pub fn dur(&self, name: &str) -> std::time::Duration {
        std::time::Duration::from_nanos(self.nanos(name).max(0) as u64)
    }

    /// `Flags().Changed`.
    pub fn changed(&self, name: &str) -> bool {
        self.changed.contains(name)
    }
}

/// Why a command line did not parse, by where cobra found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No such command (under the root).
    Unknown(String),
    /// A flag's (pflag's words).
    Flag(String),
    /// Too many or too few arguments.
    Args(String),
}

impl Refusal {
    pub fn message(&self) -> &str {
        let (Refusal::Unknown(m) | Refusal::Flag(m) | Refusal::Args(m)) = self;
        m
    }
}

/// What a command line asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The command's help (--help, or a command that is only a parent).
    Help,
    /// `help [command]`, its arguments the command.
    HelpCommand,
    Run,
}

/// The command a line names, with the root first, and what it was given (as
/// far as it parsed).
pub struct Found<'a> {
    pub chain: Vec<&'a Cmd>,
    pub ctx: Ctx,
    pub step: Result<Step, Refusal>,
}

impl Found<'_> {
    /// cobra's ValidateRequiredFlags.
    pub fn missing_required(&self) -> Option<String> {
        let cmd = self.chain.last().unwrap();
        let mut missing: Vec<&str> =
            cmd.flags.iter().filter(|f| f.required && !self.ctx.changed(f.name)).map(|f| f.name).collect();
        missing.sort_unstable();
        (!missing.is_empty()).then(|| format!("required flag(s) \"{}\" not set", missing.join("\", \"")))
    }
}

/// Finds the command args name and parses its flags and arguments.
pub fn resolve<'a>(root: &'a Cmd, args: &[String]) -> Found<'a> {
    let (chain, rest) = find(root, args);
    let cmd = *chain.last().unwrap();
    let path = path_of(&chain);
    let mut ctx = Ctx { path: path.clone(), ..Ctx::default() };
    if chain.len() == 1 && !cmd.subs.is_empty() {
        // legacyArgs: a word the root knows no command by.
        if let Some(word) = strip_flags(&rest, &known(&chain)).first() {
            let e = format!("unknown command {} for {}{}", quote(word), quote(&path), suggestions(cmd, word));
            return Found { chain, ctx, step: Err(Refusal::Unknown(e)) };
        }
    }
    let help = help_flag(cmd, false);
    let mut flags = known(&chain);
    flags.push(&help);
    for f in &flags {
        let v = if f.kind == Kind::Array { Vec::new() } else { vec![f.default.to_string()] };
        ctx.values.insert(f.name.to_string(), v);
    }
    if let Err(e) = parse_flags(&flags, &rest, &mut ctx) {
        return Found { chain, ctx, step: Err(Refusal::Flag(e)) };
    }
    let step = if ctx.bool("help") || cmd.run.is_none() {
        Ok(Step::Help)
    } else if let Err(e) = check_args(cmd, &path, &ctx.args) {
        Err(Refusal::Args(e))
    } else if cmd.help {
        Ok(Step::HelpCommand)
    } else {
        Ok(Step::Run)
    };
    Found { chain, ctx, step }
}

/// `Execute` for a command whose subcommands run by themselves: runs the one
/// args name, printing errors as cobra does; the process's exit code.
pub fn execute(root: &Cmd, args: &[String]) -> i32 {
    match dispatch(root, args) {
        Ok(()) => 0,
        Err(Fail::Exit(code)) => code,
        Err(Fail::Msg(m)) => {
            eprintln!("Error: {m}");
            1
        }
    }
}

fn dispatch(root: &Cmd, args: &[String]) -> Result<(), Fail> {
    if let Some(r) = complete(root, args) {
        let (out, err) = r.map_err(|e| Fail::Msg(e.message().into()))?;
        print!("{out}");
        eprint!("{err}");
        return Ok(());
    }
    let found = resolve(root, args);
    match &found.step {
        Err(Refusal::Unknown(e)) => {
            return Err(Fail::Msg(format!("{e}\nRun '{} --help' for usage.", found.ctx.path)));
        }
        Err(Refusal::Flag(e) | Refusal::Args(e)) => return Err(Fail::Msg(e.clone())),
        Ok(Step::Help) => {
            print!("{}", help_text(&found.chain));
            return Ok(());
        }
        Ok(Step::HelpCommand) => {
            match help_command(root, &found.ctx.args) {
                Ok(s) => print!("{s}"),
                Err(s) => eprint!("{s}"),
            }
            return Ok(());
        }
        Ok(Step::Run) => eprint!("{}", found.ctx.notices),
    }
    if let Some(e) = found.missing_required() {
        return Err(Fail::Msg(e));
    }
    let run = found.chain.last().unwrap().run.as_ref().expect("a command that runs");
    let mut ctx = found.ctx;
    run(&mut ctx)
}

fn path_of(chain: &[&Cmd]) -> String {
    chain.iter().map(|c| c.name()).collect::<Vec<_>>().join(" ")
}

/// The flags the last command of chain takes: its own, then those it
/// inherits.
fn known<'a>(chain: &[&'a Cmd]) -> Vec<&'a Flag> {
    let cmd = chain.last().unwrap();
    let mut flags: Vec<&Flag> = cmd.flags.iter().collect();
    for c in chain {
        flags.extend(c.persistent.iter());
    }
    flags
}

/// The --help every command has.
fn help_flag(cmd: &Cmd, zh: bool) -> Flag {
    let usage = if zh { "显示帮助" } else { format!("help for {}", cmd.name()).leak() };
    Flag::bool("help", usage).short('h')
}

/// `Find`: the command the leading words name, flags and their values
/// skipped as cobra's stripFlags skips them, and the words left for it.
fn find<'a>(root: &'a Cmd, args: &[String]) -> (Vec<&'a Cmd>, Vec<String>) {
    let mut chain = vec![root];
    let mut rest = args.to_vec();
    loop {
        let cmd = *chain.last().unwrap();
        // The help flag is known only once a command runs, or when the help
        // was put in Chinese (the root's).
        let help = help_flag(cmd, true);
        let mut flags = known(&chain);
        if chain.len() == 1 && root.zh {
            flags.push(&help);
        }
        let words = strip_flags(&rest, &flags);
        let Some(next) = words.first() else {
            return (chain, rest);
        };
        let Some(sub) = cmd.find(next) else {
            return (chain, rest);
        };
        minus_first(&mut rest, next, &flags);
        chain.push(sub);
    }
}

/// Whether the flag word a takes the next word as its value, as cobra
/// guesses while it looks for the command: any it does not know does.
fn takes_next(a: &str, flags: &[&Flag]) -> bool {
    if a.contains('=') {
        return false;
    }
    if let Some(name) = a.strip_prefix("--") {
        return !flags.iter().any(|f| f.name == name && f.alone());
    }
    let mut cs = a.chars();
    a.len() == 2 && cs.next() == Some('-') && {
        let c = cs.next();
        !flags.iter().any(|f| f.short == c && f.alone())
    }
}

fn strip_flags(args: &[String], flags: &[&Flag]) -> Vec<String> {
    let mut words = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if a == "--" {
            break;
        }
        if takes_next(a, flags) {
            if args.len() - i <= 1 {
                break;
            }
            i += 1;
        } else if !a.is_empty() && !a.starts_with('-') {
            words.push(a.clone());
        }
    }
    words
}

/// argsMinusFirstX.
fn minus_first(args: &mut Vec<String>, x: &str, flags: &[&Flag]) {
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            return;
        }
        if takes_next(a, flags) {
            i += 2;
            continue;
        }
        if !a.starts_with('-') && a == x {
            args.remove(i);
            return;
        }
        i += 1;
    }
}

/// findSuggestions: the commands an unknown word may have meant.
fn suggestions(cmd: &Cmd, word: &str) -> String {
    let lower = word.to_lowercase();
    let near: Vec<&str> = cmd
        .subs
        .iter()
        .filter(|c| c.available())
        .map(|c| c.name())
        .filter(|n| distance(&lower, &n.to_lowercase()) <= 2 || n.to_lowercase().starts_with(&lower))
        .collect();
    if near.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n\nDid you mean this?\n");
    for n in near {
        s.push_str(&format!("\t{n}\n"));
    }
    s
}

/// The Levenshtein distance, by bytes.
fn distance(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.bytes().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, y) in b.bytes().enumerate() {
            let up = row[j + 1];
            row[j + 1] = if x == y { diag } else { 1 + diag.min(up).min(row[j]) };
            diag = up;
        }
    }
    row[b.len()]
}

/// pflag's parse, interspersed.
fn parse_flags(flags: &[&Flag], words: &[String], ctx: &mut Ctx) -> Result<(), String> {
    fn set(ctx: &mut Ctx, f: &Flag, v: &str) -> Result<(), String> {
        f.check(v)?;
        if let Some(why) = f.deprecated {
            ctx.notices.push_str(&format!("Flag --{} has been deprecated, {why}\n", f.name));
        }
        let values = ctx.values.entry(f.name.to_string()).or_default();
        if f.kind != Kind::Array {
            values.clear();
        }
        values.push(v.to_string());
        ctx.changed.insert(f.name.to_string());
        Ok(())
    }
    let mut i = 0;
    while i < words.len() {
        let a = &words[i];
        i += 1;
        if a == "--" {
            ctx.args.extend(words[i..].iter().cloned());
            break;
        }
        if let Some(body) = a.strip_prefix("--") {
            if body.starts_with(['-', '=']) {
                return Err(format!("bad flag syntax: {a}"));
            }
            let (name, val) = match body.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (body, None),
            };
            let Some(f) = flags.iter().find(|f| f.name == name) else {
                return Err(format!("unknown flag: --{name}"));
            };
            let v = match val {
                Some(v) => v,
                None if f.alone() => "true".into(),
                None if i < words.len() => {
                    i += 1;
                    words[i - 1].clone()
                }
                None => return Err(format!("flag needs an argument: --{name}")),
            };
            set(ctx, f, &v)?;
        } else if a.starts_with('-') && a.len() > 1 {
            // Go goes by bytes: a letter past ASCII is named by its first.
            let mut left = &a.as_bytes()[1..];
            while let Some((&b, tail)) = left.split_first() {
                let c = b as char;
                let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
                let Some(f) = flags.iter().find(|f| f.short == Some(c)) else {
                    return Err(format!("unknown shorthand flag: {} in -{}", quote_char(c), text(left)));
                };
                let v = if tail.len() > 1 && tail[0] == b'=' {
                    let v = text(&tail[1..]);
                    left = &[];
                    v
                } else if f.alone() {
                    left = tail;
                    "true".into()
                } else if !tail.is_empty() {
                    left = &[];
                    text(tail)
                } else if i < words.len() {
                    left = &[];
                    i += 1;
                    words[i - 1].clone()
                } else {
                    return Err(format!("flag needs an argument: {} in -{}", quote_char(c), text(left)));
                };
                set(ctx, f, &v)?;
            }
        } else {
            ctx.args.push(a.clone());
        }
    }
    Ok(())
}

/// %q of a character.
fn quote_char(c: char) -> String {
    match c {
        '\'' => "'\\''".into(),
        '"' => "'\"'".into(),
        c => {
            let q = quote(&c.to_string());
            format!("'{}'", &q[1..q.len() - 1])
        }
    }
}

fn check_args(cmd: &Cmd, path: &str, args: &[String]) -> Result<(), String> {
    let n = args.len();
    match cmd.args {
        Args::None if n > 0 => Err(format!("unknown command {} for {}", quote(&args[0]), quote(path))),
        Args::Exact(k) if n != k => Err(format!("accepts {k} arg(s), received {n}")),
        Args::Max(k) if n > k => Err(format!("accepts at most {k} arg(s), received {n}")),
        Args::Min(k) if n < k => Err(format!("requires at least {k} arg(s), only received {n}")),
        Args::Range(lo, hi) if n < lo || n > hi => Err(format!("accepts between {lo} and {hi} arg(s), received {n}")),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// Help.

/// pflag's FlagUsages of flags, sorted by name.
fn flag_usages(flags: &[&Flag]) -> String {
    let mut fs: Vec<&Flag> = flags.iter().copied().filter(|f| !f.hidden).collect();
    fs.sort_by_key(|f| f.name);
    let mut lines = Vec::new();
    let mut max = 0;
    for f in fs {
        let mut line = match f.short {
            Some(c) => format!("  -{c}, --{}", f.name),
            None => format!("      --{}", f.name),
        };
        let (takes, mut usage) = f.unquoted();
        if !takes.is_empty() {
            line.push(' ');
            line.push_str(&takes);
        }
        max = max.max(line.len());
        if !f.zero() {
            if f.kind == Kind::Str {
                usage.push_str(&format!(" (default {})", quote(&f.default)));
            } else {
                usage.push_str(&format!(" (default {})", f.default));
            }
        }
        lines.push((line, usage));
    }
    let mut out = String::new();
    for (line, usage) in lines {
        let pad = " ".repeat(max + 1 - line.len());
        let usage = usage.replace('\n', &format!("\n{}", " ".repeat(max + 3)));
        out.push_str(&format!("{line} {pad} {usage}\n"));
    }
    out
}

fn use_line(chain: &[&Cmd]) -> String {
    let cmd = chain.last().unwrap();
    let mut line = match chain.len() {
        1 => cmd.use_.to_string(),
        n => format!("{} {}", path_of(&chain[..n - 1]), cmd.use_),
    };
    if !cmd.bare_use && !line.contains("[flags]") {
        line.push_str(" [flags]");
    }
    line
}

/// The words of the usage's frame.
struct Frame {
    usage: &'static str,
    command: &'static str,
    aliases: &'static str,
    examples: &'static str,
    commands: &'static str,
    flags: &'static str,
    global: &'static str,
    more: fn(&str) -> String,
}

const EN: Frame = Frame {
    usage: "Usage:",
    command: "[command]",
    aliases: "Aliases:",
    examples: "Examples:",
    commands: "Available Commands:",
    flags: "Flags:",
    global: "Global Flags:",
    more: |path| format!("Use \"{path} [command] --help\" for more information about a command."),
};

const ZH: Frame = Frame {
    usage: "用法：",
    command: "[命令]",
    aliases: "别名：",
    examples: "示例：",
    commands: "可用命令：",
    flags: "选项：",
    global: "全局选项：",
    more: |path| format!("运行 \"{path} [命令] --help\" 查看命令的详细说明。"),
};

/// The usage of the last command of chain; helped: with its --help flag,
/// which cobra adds as it runs or prints a command's help.
fn usage_text(chain: &[&Cmd], helped: bool) -> String {
    let cmd = *chain.last().unwrap();
    let root = chain[0];
    let w = if root.zh { ZH } else { EN };
    let path = path_of(chain);
    let subs = cmd.listed();
    let mut s = String::from(w.usage);
    if cmd.run.is_some() {
        s.push_str(&format!("\n  {}", use_line(chain)));
    }
    if !subs.is_empty() {
        s.push_str(&format!("\n  {path} {}", w.command));
    }
    if !cmd.aliases.is_empty() {
        s.push_str(&format!("\n\n{}\n  {}, {}", w.aliases, cmd.name(), cmd.aliases.join(", ")));
    }
    if !cmd.example.is_empty() {
        s.push_str(&format!("\n\n{}\n{}", w.examples, cmd.example));
    }
    if !subs.is_empty() {
        // Hidden commands count for the width.
        let pad = cmd.subs.iter().map(|c| c.name().len()).max().unwrap_or(0).max(11);
        s.push_str(&format!("\n\n{}", w.commands));
        for c in &subs {
            s.push_str(&format!("\n  {:<pad$} {}", c.name(), c.short));
        }
    }
    let help = help_flag(cmd, root.zh && chain.len() == 1);
    let mut local: Vec<&Flag> = cmd.flags.iter().chain(cmd.persistent.iter()).collect();
    if helped {
        local.push(&help);
    }
    s.push_str(&format!("\n\n{}\n{}", w.flags, flag_usages(&local).trim_end()));
    let inherited: Vec<&Flag> = chain[..chain.len() - 1].iter().flat_map(|c| c.persistent.iter()).collect();
    if inherited.iter().any(|f| !f.hidden) {
        s.push_str(&format!("\n\n{}\n{}", w.global, flag_usages(&inherited).trim_end()));
    }
    if !subs.is_empty() {
        s.push_str(&format!("\n\n{}", (w.more)(&path)));
    }
    s.push('\n');
    s
}

/// cobra's help: the long (or short) text, then the usage.
pub fn help_text(chain: &[&Cmd]) -> String {
    let cmd = chain.last().unwrap();
    let about = if cmd.long.is_empty() { cmd.short } else { cmd.long };
    let mut s = String::new();
    if !about.is_empty() {
        s.push_str(about.trim_end());
        s.push_str("\n\n");
    }
    s.push_str(&usage_text(chain, true));
    s
}

/// `help [command]`: what it prints, or for a command there is none of, on
/// cobra's OutOrStderr.
pub fn help_command(root: &Cmd, args: &[String]) -> Result<String, String> {
    let (chain, rest) = find(root, args);
    if chain.len() == 1 && !strip_flags(&rest, &known(&chain)).is_empty() {
        let topic = args.iter().map(|a| go_hash_quote(a)).collect::<Vec<_>>().join(" ");
        // Its --help flag is made as it runs, or as it is put into Chinese.
        return Err(format!("Unknown help topic [{topic}]\n{}", usage_text(&[root], root.zh)));
    }
    Ok(help_text(&chain))
}

/// %#q of a string: between backquotes when it can be.
fn go_hash_quote(s: &str) -> String {
    if s.chars().any(|c| c == '`' || c == '\u{feff}' || c == '\u{7f}' || (c < ' ' && c != '\t')) {
        return quote(s);
    }
    format!("`{s}`")
}

/// Every command a person can run, with its path (tests).
pub fn walk<'a>(c: &'a Cmd, path: &str, f: &mut dyn FnMut(&str, &'a Cmd)) {
    if c.hidden || c.help {
        return;
    }
    let p = if path.is_empty() { c.name().to_string() } else { format!("{path} {}", c.name()) };
    f(&p, c);
    for s in &c.subs {
        walk(s, &p, f);
    }
}

// ---------------------------------------------------------------------------
// Shell completion.

const COMP_NO_SPACE: u32 = 2;
const COMP_NO_FILES: u32 = 4;

/// `__complete` (or `__completeNoDesc`) with the words typed so far, the
/// last being completed: what the shells' scripts read on stdout, and what
/// goes to stderr. None when args do not ask for it.
pub fn complete(root: &Cmd, args: &[String]) -> Option<Result<(String, String), Refusal>> {
    let (chain, rest) = find(root, args);
    let word = strip_flags(&rest, &known(&chain)).first()?.clone();
    if chain.len() > 1 || !matches!(word.as_str(), "__complete" | "__completeNoDesc") {
        return None;
    }
    let mut rest = rest;
    minus_first(&mut rest, &word, &known(&chain));
    if rest.is_empty() {
        return Some(Err(Refusal::Args("requires at least 1 arg(s), only received 0".into())));
    }
    let mut descriptions = word == "__complete";
    if descriptions {
        let program: String =
            root.name().to_uppercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let v = ["COMPLETION_DESCRIPTIONS"]
            .iter()
            .flat_map(|s| [format!("{program}_{s}"), format!("COBRA_{s}")])
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty());
        if let Some(on) = v.and_then(|v| parse_bool(&v)) {
            descriptions = on;
        }
    }
    let (comps, directive, err) = completions(root, &rest);
    let mut out = String::new();
    for (word, about) in comps {
        let line = if descriptions && !about.is_empty() { format!("{word}\t{about}") } else { word };
        out.push_str(line.split('\n').next().unwrap_or("").trim());
        out.push('\n');
    }
    out.push_str(&format!(":{directive}\n"));
    let mut errs = String::new();
    if let Some(e) = err {
        errs.push_str(&format!("[Debug] [Error] {e}\n"));
    }
    let name = match directive {
        COMP_NO_SPACE => "ShellCompDirectiveNoSpace",
        COMP_NO_FILES => "ShellCompDirectiveNoFileComp",
        _ => "ShellCompDirectiveDefault",
    };
    errs.push_str(&format!("Completion ended with directive: {name}\n"));
    Some(Ok((out, errs)))
}

type Completions = (Vec<(String, String)>, u32, Option<String>);

/// getCompletions.
fn completions(root: &Cmd, args: &[String]) -> Completions {
    let (typed, before) = args.split_last().unwrap();
    let go_list = |v: &[String]| format!("[{}]", v.join(" "));
    let (chain, rest) = find(root, before);
    if chain.len() == 1 && !strip_flags(&rest, &known(&chain)).is_empty() {
        return (Vec::new(), 0, Some(format!("unable to find a command for arguments: {}", go_list(before))));
    }
    let cmd = *chain.last().unwrap();
    let help = help_flag(cmd, root.zh && chain.len() == 1);
    let mut flags = known(&chain);
    flags.push(&help);
    let (flag, rest, typed, flag_err) = flag_completion(cmd, &flags, rest, typed.clone());
    let parse = |words: &[String]| {
        let mut ctx = Ctx::default();
        parse_flags(&flags, words, &mut ctx).map(|()| ctx)
    };
    let mut ended = rest.clone();
    ended.push("--".into());
    let with_end = parse(&ended).map(|c| c.args.len()).unwrap_or(0);
    let ctx = match parse(&rest) {
        Ok(c) => c,
        Err(e) => {
            return (Vec::new(), 0, Some(format!("Error while parsing flags from args {}: {e}", go_list(&rest))));
        }
    };
    // A "--" before the word: no flags after it.
    let want_flags = with_end <= ctx.args.len();
    if let Some(e) = flag_err
        && want_flags
    {
        return (Vec::new(), 0, Some(e));
    }
    if ctx.changed("help") {
        return (Vec::new(), COMP_NO_FILES, None);
    }
    let mut inherited: Vec<&Flag> = chain[..chain.len() - 1].iter().flat_map(|c| c.persistent.iter()).collect();
    let mut own: Vec<&Flag> = cmd.flags.iter().chain(cmd.persistent.iter()).collect();
    own.push(&help);
    inherited.sort_by_key(|f| f.name);
    own.sort_by_key(|f| f.name);
    let names = |f: &Flag| -> Vec<(String, String)> {
        if f.hidden || f.deprecated.is_some() {
            return Vec::new();
        }
        let mut v = vec![format!("--{}", f.name)];
        v.extend(f.short.map(|c| format!("-{c}")));
        v.into_iter().filter(|n| n.starts_with(&typed)).map(|n| (n, f.usage.to_string())).collect()
    };
    let required = || -> Vec<(String, String)> {
        inherited.iter().chain(&own).filter(|f| f.required && !ctx.changed(f.name)).flat_map(|f| names(f)).collect()
    };
    if flag.is_none() && typed.starts_with('-') && !typed.contains('=') && want_flags {
        let mut out = required();
        if out.is_empty() {
            let left = inherited.iter().chain(&own).filter(|f| !ctx.changed(f.name) || f.kind == Kind::Array);
            out = left.flat_map(|f| names(f)).collect();
        }
        return (out, COMP_NO_FILES, None);
    }
    let mut out = Vec::new();
    let mut directive = 0;
    if flag.is_none() {
        let list = |out: &mut Vec<(String, String)>, c: &Cmd| {
            for s in c.listed() {
                if s.name().starts_with(&typed) {
                    out.push((s.name().into(), s.short.into()));
                }
            }
        };
        if ctx.args.is_empty() && !cmd.flags.iter().any(|f| ctx.changed(f.name)) && !cmd.subs.is_empty() {
            list(&mut out, cmd);
            directive = COMP_NO_FILES;
        }
        out.extend(required());
        if cmd.help {
            let (topic, left) = find(root, &ctx.args);
            if topic.len() > 1 || strip_flags(&left, &known(&topic)).is_empty() {
                list(&mut out, topic.last().unwrap());
            }
            directive = COMP_NO_FILES;
        }
    }
    if cmd.no_files && !(flag.is_some() && want_flags) {
        directive = COMP_NO_FILES;
    }
    (out, directive, None)
}

/// checkIfFlagCompletion: the flag whose value is being typed, if one is,
/// the words left without it, and the value so far.
fn flag_completion<'a>(
    cmd: &Cmd,
    flags: &[&'a Flag],
    args: Vec<String>,
    last: String,
) -> (Option<&'a Flag>, Vec<String>, String, Option<String>) {
    let mut name = String::new();
    let mut trimmed = args.clone();
    let mut value = last.clone();
    let mut with_equal = false;
    if last.starts_with('-') {
        let Some(at) = last.find('=') else {
            return (None, args, last, None);
        };
        name =
            if last[..at].starts_with("--") { last[2..at].into() } else { last[..at].chars().last().unwrap().into() };
        value = last[at + 1..].into();
        with_equal = true;
    }
    if name.is_empty()
        && let Some(prev) = args.last()
        && ((prev.len() >= 3 && prev.starts_with("--"))
            || (prev.len() >= 2 && prev.starts_with('-') && !prev.starts_with("--")))
        && !prev.contains('=')
    {
        name = match prev.strip_prefix("--") {
            Some(n) => n.into(),
            None => prev.chars().last().unwrap().into(),
        };
        trimmed.pop();
    }
    if name.is_empty() {
        return (None, trimmed, value, None);
    }
    let mut cs = name.chars();
    let short = cs.next().filter(|_| cs.next().is_none());
    let flag = flags.iter().copied().find(|f| if short.is_some() { f.short == short } else { f.name == name });
    let Some(flag) = flag else {
        return (None, args, last, Some(format!("Subcommand '{}' does not support flag '{name}'", cmd.name())));
    };
    if !with_equal && flag.alone() {
        return (None, args, value, None);
    }
    (Some(flag), trimmed, value, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> Cmd {
        Cmd::new("t", "a test")
            .persistent(Flag::str("data-dir", "/d", "data directory"))
            .persistent(Flag::bool("verbose", "debug logging").short('v'))
            .child(
                Cmd::new("run", "Run it")
                    .flag(Flag::int("max", "at most"))
                    .flag(Flag::dur("wait", "how long"))
                    .args(Args::None)
                    .run(|c| {
                        if c.int("max") == 7 && c.changed("wait") && c.str("data-dir") == "/x" && c.bool("verbose") {
                            Ok(())
                        } else {
                            Err(Fail::Exit(9))
                        }
                    }),
            )
            .child(Cmd::new("one <x>", "One").args(Args::Exact(1)).run(|_| Ok(())))
            .with_help()
    }

    fn go(args: &[&str]) -> Result<(), Fail> {
        dispatch(&root(), &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    fn msg(r: Result<(), Fail>) -> String {
        match r {
            Err(Fail::Msg(m)) => m,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn flags_and_errors_as_cobra_has_them() {
        assert!(go(&["--data-dir", "/x", "run", "--max=7", "-v", "--wait", "2s"]).is_ok());
        assert!(go(&["run", "--max", "7", "--wait=1m", "--data-dir=/x", "-v"]).is_ok());
        assert_eq!(msg(go(&["run", "--nope"])), "unknown flag: --nope");
        assert_eq!(msg(go(&["run", "-x"])), "unknown shorthand flag: 'x' in -x");
        assert_eq!(msg(go(&["run", "-vx"])), "unknown shorthand flag: 'x' in -x");
        assert_eq!(msg(go(&["run", "--=1"])), "bad flag syntax: --=1");
        assert_eq!(msg(go(&["run", "--max"])), "flag needs an argument: --max");
        assert_eq!(
            msg(go(&["run", "--max", "x"])),
            r#"invalid argument "x" for "--max" flag: strconv.ParseInt: parsing "x": invalid syntax"#
        );
        assert_eq!(
            msg(go(&["run", "-v=x"])),
            r#"invalid argument "x" for "-v, --verbose" flag: strconv.ParseBool: parsing "x": invalid syntax"#
        );
        assert_eq!(msg(go(&["run", "extra"])), r#"unknown command "extra" for "t run""#);
        assert_eq!(msg(go(&["one"])), "accepts 1 arg(s), received 0");
        assert_eq!(
            msg(go(&["nope"])),
            "unknown command \"nope\" for \"t\"\n\nDid you mean this?\n\tone\n\nRun 't --help' for usage."
        );
        assert_eq!(msg(go(&["other"])), "unknown command \"other\" for \"t\"\nRun 't --help' for usage.");
        assert_eq!(
            msg(go(&["rin"])),
            "unknown command \"rin\" for \"t\"\n\nDid you mean this?\n\trun\n\nRun 't --help' for usage."
        );
        assert!(go(&["one", "a"]).is_ok());
    }

    #[test]
    fn numbers_as_strconv_reads_them() {
        assert_eq!(parse_int("0x1F", true, 64), Ok(31));
        assert_eq!(parse_int("010", true, 64), Ok(8));
        assert_eq!(parse_int("0x_1f", false, 64), Ok(31));
        assert_eq!(parse_int("-3", true, 64), Ok(-3));
        assert_eq!(parse_int("-3", false, 32), Err(r#"strconv.ParseUint: parsing "-3": invalid syntax"#.into()));
        assert_eq!(
            parse_int("99999999999", false, 32),
            Err(r#"strconv.ParseUint: parsing "99999999999": value out of range"#.into())
        );
    }

    #[test]
    fn usages_line_up_as_pflag_has_them() {
        let f = [
            Flag::str("data-dir", "/d", "data directory"),
            Flag::bool("verbose", "debug logging").short('v'),
            Flag::bool("help", "help for t").short('h'),
        ];
        let refs: Vec<&Flag> = f.iter().collect();
        assert_eq!(
            flag_usages(&refs),
            "      --data-dir string   data directory (default \"/d\")\n  -h, --help              help for t\n  -v, --verbose           debug logging\n"
        );
        let f = Flag::str("as", "", "who you are, see `message hook` there");
        assert_eq!(flag_usages(&[&f]), "      --as message hook   who you are, see message hook there\n");
    }
}
