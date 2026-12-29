//! The command line as cobra and pflag read it, for `aided`'s commands: the
//! same flags, the same errors ("Error: …", exit 1) and the same help text
//! (cobra's default template, pflag's flag usages).

use std::collections::{HashMap, HashSet};

/// A flag's type, as pflag names it in help.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Str,
    Int,
    Dur,
}

/// A flag.
#[derive(Clone, Debug)]
pub struct Flag {
    pub name: &'static str,
    pub short: Option<char>,
    pub kind: Kind,
    pub default: String,
    pub usage: &'static str,
    pub hidden: bool,
    pub required: bool,
    pub deprecated: Option<&'static str>,
}

impl Flag {
    pub fn new(name: &'static str, kind: Kind, default: impl Into<String>, usage: &'static str) -> Flag {
        Flag {
            name,
            short: None,
            kind,
            default: default.into(),
            usage,
            hidden: false,
            required: false,
            deprecated: None,
        }
    }

    pub fn bool(name: &'static str, usage: &'static str) -> Flag {
        Flag::new(name, Kind::Bool, "false", usage)
    }

    pub fn str(name: &'static str, default: impl Into<String>, usage: &'static str) -> Flag {
        Flag::new(name, Kind::Str, default, usage)
    }

    pub fn int(name: &'static str, usage: &'static str) -> Flag {
        Flag::new(name, Kind::Int, "0", usage)
    }

    pub fn dur(name: &'static str, usage: &'static str) -> Flag {
        Flag::new(name, Kind::Dur, "0s", usage)
    }

    pub fn short(mut self, c: char) -> Flag {
        self.short = Some(c);
        self
    }

    pub fn hidden(mut self) -> Flag {
        self.hidden = true;
        self
    }

    pub fn required(mut self) -> Flag {
        self.required = true;
        self
    }

    pub fn deprecated(mut self, why: &'static str) -> Flag {
        self.deprecated = Some(why);
        self.hidden = true;
        self
    }

    fn zero(&self) -> bool {
        match self.kind {
            Kind::Bool => self.default == "false",
            Kind::Str => self.default.is_empty(),
            Kind::Int => self.default == "0",
            Kind::Dur => self.default == "0s",
        }
    }

    fn varname(&self) -> &'static str {
        match self.kind {
            Kind::Bool => "",
            Kind::Str => "string",
            Kind::Int => "int",
            Kind::Dur => "duration",
        }
    }

    /// pflag's check of a value given.
    fn check(&self, v: &str) -> Result<(), String> {
        let bad = |why: String| format!("invalid argument {:?} for \"{}\" flag: {why}", v, self.spelled());
        match self.kind {
            Kind::Str => Ok(()),
            Kind::Bool => parse_bool(v)
                .map(|_| ())
                .ok_or_else(|| bad(format!("strconv.ParseBool: parsing {v:?}: invalid syntax"))),
            Kind::Int => v
                .parse::<i64>()
                .map(|_| ())
                .map_err(|_| bad(format!("strconv.ParseInt: parsing {v:?}: invalid syntax"))),
            Kind::Dur => aide_cli::godur::parse(v).map(|_| ()).map_err(bad),
        }
    }

    fn spelled(&self) -> String {
        match self.short {
            Some(c) => format!("-{c}, --{}", self.name),
            None => format!("--{}", self.name),
        }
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

/// What a command takes besides its flags.
#[derive(Clone, Copy, Debug)]
pub enum Args {
    /// Anything (cobra's legacy check: the root refuses an unknown command).
    Any,
    None,
    Exact(usize),
    Max(usize),
    Min(usize),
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
pub type Run = Box<dyn Fn(&mut Ctx) -> Result<(), Fail>>;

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
        }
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

    pub fn sub(mut self, c: Cmd) -> Cmd {
        self.subs.push(c);
        self
    }

    pub fn run(mut self, f: impl Fn(&mut Ctx) -> Result<(), Fail> + 'static) -> Cmd {
        self.run = Some(Box::new(f));
        self
    }

    pub fn name(&self) -> &'static str {
        self.use_.split(' ').next().unwrap_or(self.use_)
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.subs.iter().position(|c| c.name() == name || c.aliases.contains(&name))
    }

    fn available_subs(&self) -> Vec<&Cmd> {
        let mut v: Vec<&Cmd> = self.subs.iter().filter(|c| !c.hidden).collect();
        v.sort_by_key(|c| c.name());
        v
    }
}

/// What a run is given: its arguments, its flags' values, and which were
/// given.
pub struct Ctx {
    pub path: String,
    pub args: Vec<String>,
    values: HashMap<String, String>,
    changed: HashSet<String>,
}

impl Ctx {
    /// A context of its own (tests).
    pub fn with(values: &[(&str, &str)]) -> Ctx {
        Ctx {
            path: String::new(),
            args: Vec::new(),
            values: values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            changed: values.iter().map(|(k, _)| k.to_string()).collect(),
        }
    }

    pub fn str(&self, name: &str) -> String {
        self.values.get(name).cloned().unwrap_or_default()
    }

    pub fn bool(&self, name: &str) -> bool {
        self.values.get(name).and_then(|v| parse_bool(v)).unwrap_or(false)
    }

    pub fn int(&self, name: &str) -> i64 {
        self.values.get(name).and_then(|v| v.parse().ok()).unwrap_or(0)
    }

    pub fn dur(&self, name: &str) -> std::time::Duration {
        let n = self.values.get(name).and_then(|v| aide_cli::godur::parse(v).ok()).unwrap_or(0);
        std::time::Duration::from_nanos(n.max(0) as u64)
    }

    /// `Flags().Changed`.
    pub fn changed(&self, name: &str) -> bool {
        self.changed.contains(name)
    }
}

/// `Execute`: runs the command args name, printing errors as cobra does;
/// the process's exit code.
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
    // Find the command: the leading words that name subcommands, flags
    // (and their values) skipped as cobra's stripFlags skips them.
    let mut chain: Vec<&Cmd> = vec![root];
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    let mut descending = true;
    while i < args.len() {
        let a = &args[i];
        let cur = *chain.last().unwrap();
        if a == "--" {
            rest.extend(args[i..].iter().cloned());
            break;
        }
        if a.starts_with('-') && a.len() > 1 {
            rest.push(a.clone());
            if !a.contains('=') && takes_value(&chain, a) && i + 1 < args.len() {
                rest.push(args[i + 1].clone());
                i += 1;
            }
        } else if descending && let Some(j) = cur.find(a) {
            chain.push(&cur.subs[j]);
        } else if descending && chain.len() == 1 && a == "help" {
            return help_command(root, &args[i + 1..]);
        } else {
            descending = false;
            rest.push(a.clone());
        }
        i += 1;
    }
    let cmd = *chain.last().unwrap();
    let path = chain.iter().map(|c| c.name()).collect::<Vec<_>>().join(" ");
    let mut flags: Vec<&Flag> = cmd.flags.iter().collect();
    for c in &chain {
        flags.extend(c.persistent.iter());
    }
    let help = Flag::bool("help", "").short('h');
    flags.push(&help);
    let mut ctx = Ctx { path: path.clone(), args: Vec::new(), values: HashMap::new(), changed: HashSet::new() };
    for f in &flags {
        ctx.values.insert(f.name.to_string(), f.default.clone());
    }
    parse_flags(&flags, &rest, &mut ctx)?;
    if ctx.bool("help") {
        print!("{}", help_text(&chain));
        return Ok(());
    }
    let Some(run) = &cmd.run else {
        if chain.len() == 1 && !ctx.args.is_empty() {
            return Err(Fail::Msg(format!(
                "unknown command {:?} for {:?}\nRun '{path} --help' for usage.",
                ctx.args[0], path
            )));
        }
        print!("{}", help_text(&chain));
        return Ok(());
    };
    check_args(cmd, &path, &ctx.args)?;
    for f in &cmd.flags {
        if f.required && !ctx.changed(f.name) {
            return Err(Fail::Msg(format!("required flag(s) \"{}\" not set", f.name)));
        }
    }
    run(&mut ctx)
}

/// `aided help [command]`.
fn help_command(root: &Cmd, args: &[String]) -> Result<(), Fail> {
    let mut chain = vec![root];
    for a in args {
        let cur = *chain.last().unwrap();
        match cur.find(a) {
            Some(j) => chain.push(&cur.subs[j]),
            None => {
                println!("Unknown help topic {:?}", args);
                print!("{}", usage_text(&chain));
                return Ok(());
            }
        }
    }
    print!("{}", help_text(&chain));
    Ok(())
}

fn find_flag<'a>(flags: &[&'a Flag], name: &str) -> Option<&'a Flag> {
    flags.iter().copied().find(|f| f.name == name)
}

fn find_short<'a>(flags: &[&'a Flag], c: char) -> Option<&'a Flag> {
    flags.iter().copied().find(|f| f.short == Some(c))
}

/// Whether a flag word takes the next word as its value (for finding the
/// command; unknown flags are reported later).
fn takes_value(chain: &[&Cmd], a: &str) -> bool {
    let mut flags: Vec<&Flag> = chain.last().map(|c| c.flags.iter().collect()).unwrap_or_default();
    for c in chain {
        flags.extend(c.persistent.iter());
    }
    if let Some(name) = a.strip_prefix("--") {
        return find_flag(&flags, name).is_some_and(|f| f.kind != Kind::Bool);
    }
    let shorts: Vec<char> = a[1..].chars().collect();
    match shorts.last() {
        Some(c) if shorts.len() == 1 => find_short(&flags, *c).is_some_and(|f| f.kind != Kind::Bool),
        _ => false,
    }
}

/// pflag's parse, interspersed.
fn parse_flags(flags: &[&Flag], words: &[String], ctx: &mut Ctx) -> Result<(), Fail> {
    let set = |ctx: &mut Ctx, f: &Flag, v: &str| -> Result<(), Fail> {
        f.check(v).map_err(Fail::Msg)?;
        if let Some(why) = f.deprecated {
            eprintln!("Flag --{} has been deprecated, {why}", f.name);
        }
        ctx.values.insert(f.name.to_string(), v.to_string());
        ctx.changed.insert(f.name.to_string());
        Ok(())
    };
    let mut i = 0;
    while i < words.len() {
        let a = &words[i];
        i += 1;
        if a == "--" {
            ctx.args.extend(words[i..].iter().cloned());
            break;
        }
        if let Some(body) = a.strip_prefix("--") {
            let (name, val) = match body.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (body, None),
            };
            let Some(f) = find_flag(flags, name) else {
                return Err(Fail::Msg(format!("unknown flag: --{name}")));
            };
            let v = match val {
                Some(v) => v,
                None if f.kind == Kind::Bool => "true".into(),
                None if i < words.len() => {
                    i += 1;
                    words[i - 1].clone()
                }
                None => return Err(Fail::Msg(format!("flag needs an argument: {a}"))),
            };
            set(ctx, f, &v)?;
        } else if a.starts_with('-') && a.len() > 1 {
            let chars: Vec<char> = a[1..].chars().collect();
            let mut j = 0;
            while j < chars.len() {
                let c = chars[j];
                let Some(f) = find_short(flags, c) else {
                    return Err(Fail::Msg(format!("unknown shorthand flag: '{c}' in {a}")));
                };
                if f.kind == Kind::Bool {
                    if chars.get(j + 1) == Some(&'=') {
                        let v: String = chars[j + 2..].iter().collect();
                        set(ctx, f, &v)?;
                        break;
                    }
                    set(ctx, f, "true")?;
                    j += 1;
                    continue;
                }
                let tail: String = chars[j + 1..].iter().collect();
                let v = if let Some(t) = tail.strip_prefix('=') {
                    t.to_string()
                } else if !tail.is_empty() {
                    tail
                } else if i < words.len() {
                    i += 1;
                    words[i - 1].clone()
                } else {
                    return Err(Fail::Msg(format!("flag needs an argument: '{c}' in {a}")));
                };
                set(ctx, f, &v)?;
                break;
            }
        } else {
            ctx.args.push(a.clone());
        }
    }
    Ok(())
}

fn check_args(cmd: &Cmd, path: &str, args: &[String]) -> Result<(), Fail> {
    let n = args.len();
    match cmd.args {
        Args::Any => Ok(()),
        Args::None if n > 0 => Err(Fail::Msg(format!("unknown command {:?} for {:?}", args[0], path))),
        Args::Exact(k) if n != k => Err(Fail::Msg(format!("accepts {k} arg(s), received {n}"))),
        Args::Max(k) if n > k => Err(Fail::Msg(format!("accepts at most {k} arg(s), received {n}"))),
        Args::Min(k) if n < k => Err(Fail::Msg(format!("requires at least {k} arg(s), only received {n}"))),
        _ => Ok(()),
    }
}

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
        if !f.varname().is_empty() {
            line.push(' ');
            line.push_str(f.varname());
        }
        max = max.max(line.chars().count());
        let mut usage = f.usage.to_string();
        if !f.zero() {
            if f.kind == Kind::Str {
                usage.push_str(&format!(" (default {:?})", f.default));
            } else {
                usage.push_str(&format!(" (default {})", f.default));
            }
        }
        lines.push((line, usage));
    }
    let mut out = String::new();
    for (line, usage) in lines {
        let pad = " ".repeat(max - line.chars().count() + 1);
        out.push_str(&format!("{line} {pad} {usage}\n"));
    }
    out
}

fn use_line(chain: &[&Cmd]) -> String {
    let cmd = chain.last().unwrap();
    let parent: Vec<&str> = chain[..chain.len() - 1].iter().map(|c| c.name()).collect();
    let mut line = if parent.is_empty() { cmd.use_.to_string() } else { format!("{} {}", parent.join(" "), cmd.use_) };
    if !line.contains("[flags]") {
        line.push_str(" [flags]");
    }
    line
}

fn usage_text(chain: &[&Cmd]) -> String {
    let cmd = *chain.last().unwrap();
    let path = chain.iter().map(|c| c.name()).collect::<Vec<_>>().join(" ");
    let subs = cmd.available_subs();
    let mut s = String::from("Usage:");
    if cmd.run.is_some() {
        s.push_str(&format!("\n  {}", use_line(chain)));
    }
    if !subs.is_empty() {
        s.push_str(&format!("\n  {path} [command]"));
    }
    if !cmd.aliases.is_empty() {
        s.push_str(&format!("\n\nAliases:\n  {}, {}", cmd.name(), cmd.aliases.join(", ")));
    }
    if !cmd.example.is_empty() {
        s.push_str(&format!("\n\nExamples:\n{}", cmd.example));
    }
    if !subs.is_empty() {
        let mut names: Vec<(&str, &str)> = subs.iter().map(|c| (c.name(), c.short)).collect();
        if chain.len() == 1 {
            names.push(("help", "Help about any command"));
        }
        names.sort();
        let pad = names.iter().map(|(n, _)| n.len()).max().unwrap_or(0).max(11);
        s.push_str("\n\nAvailable Commands:");
        for (n, short) in names {
            s.push_str(&format!("\n  {n:<pad$} {short}"));
        }
    }
    let help_usage = format!("help for {}", cmd.name());
    let help = Flag { usage: Box::leak(help_usage.into_boxed_str()), ..Flag::bool("help", "").short('h') };
    let mut local: Vec<&Flag> = cmd.flags.iter().chain(cmd.persistent.iter()).collect();
    local.push(&help);
    s.push_str(&format!("\n\nFlags:\n{}", flag_usages(&local).trim_end()));
    let inherited: Vec<&Flag> = chain[..chain.len() - 1].iter().flat_map(|c| c.persistent.iter()).collect();
    if inherited.iter().any(|f| !f.hidden) {
        s.push_str(&format!("\n\nGlobal Flags:\n{}", flag_usages(&inherited).trim_end()));
    }
    if !subs.is_empty() {
        s.push_str(&format!("\n\nUse \"{path} [command] --help\" for more information about a command."));
    }
    s.push('\n');
    s
}

/// cobra's help: the long (or short) text, then the usage.
fn help_text(chain: &[&Cmd]) -> String {
    let cmd = chain.last().unwrap();
    let about = if cmd.long.is_empty() { cmd.short } else { cmd.long };
    let mut s = String::new();
    if !about.is_empty() {
        s.push_str(about.trim_end());
        s.push_str("\n\n");
    }
    s.push_str(&usage_text(chain));
    s
}

/// Every command a person can run, with its path (tests).
#[cfg(test)]
pub fn walk<'a>(c: &'a Cmd, path: &str, f: &mut dyn FnMut(&str, &'a Cmd)) {
    if c.hidden {
        return;
    }
    let p = if path.is_empty() { c.name().to_string() } else { format!("{path} {}", c.name()) };
    f(&p, c);
    for s in &c.subs {
        walk(s, &p, f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> Cmd {
        Cmd::new("t", "a test")
            .persistent(Flag::str("data-dir", "/d", "data directory"))
            .persistent(Flag::bool("verbose", "debug logging").short('v'))
            .sub(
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
            .sub(Cmd::new("one <x>", "One").args(Args::Exact(1)).run(|_| Ok(())))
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
        assert_eq!(msg(go(&["run", "--max"])), "flag needs an argument: --max");
        assert_eq!(
            msg(go(&["run", "--max", "x"])),
            r#"invalid argument "x" for "--max" flag: strconv.ParseInt: parsing "x": invalid syntax"#
        );
        assert_eq!(msg(go(&["run", "extra"])), r#"unknown command "extra" for "t run""#);
        assert_eq!(msg(go(&["one"])), "accepts 1 arg(s), received 0");
        assert_eq!(msg(go(&["nope"])), "unknown command \"nope\" for \"t\"\nRun 't --help' for usage.");
        assert!(go(&["one", "a"]).is_ok());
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
    }
}
