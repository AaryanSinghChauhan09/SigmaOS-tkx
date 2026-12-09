//! tkx model — Tcl/Tk widget tree, geometry managers
//! (pack/grid/place), bindings, and a Tcl command/substitution parser.

use std::collections::BTreeMap;

// ---------- Tcl command parsing ----------

/// A parsed Tcl command word.
#[derive(Debug, Clone, PartialEq)]
pub enum Word {
    /// Literal text.
    Lit(String),
    /// `$var` / `${var}` substitution.
    Var(String),
    /// `[command args]` command substitution.
    Subst(Vec<Command>),
    /// `\x` escape (newline→space, etc).
    Escape(char),
}

/// One Tcl command: command word + argument words.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub words: Vec<Word>,
    pub line: usize,
}

impl Command {
    /// Command name (first word literal).
    pub fn name(&self) -> &str {
        match self.words.first() {
            Some(Word::Lit(s)) => s,
            _ => "",
        }
    }
    /// Literal argument at index (None if substitution/escape).
    pub fn arg(&self, i: usize) -> Option<&str> {
        match self.words.get(i) {
            Some(Word::Lit(s)) => Some(s),
            _ => None,
        }
    }
}

/// Parse Tcl script text into commands (newline/semicolon separated).
/// Handles `{…}`/`[…]` nesting, quotes, `$vars`, escapes — one level of
/// command substitution recorded structurally.
pub fn parse_tcl(script: &str) -> Vec<Command> {
    let mut cmds = Vec::new();
    let mut p = TclParser {
        s: script.as_bytes(),
        pos: 0,
        line: 1,
    };
    while let Some(c) = p.parse_command() {
        cmds.push(c);
    }
    cmds
}

struct TclParser<'a> {
    s: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> TclParser<'a> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }
    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
        }
        Some(b)
    }
    fn skip_ws_sep(&mut self) -> bool {
        // returns true if a command separator was consumed
        let mut sep = false;
        loop {
            while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                if self.peek() == Some(b'\n') {
                    sep = true;
                }
                self.bump();
            }
            if self.peek() == Some(b';') {
                self.bump();
                sep = true;
                continue;
            }
            if self.peek() == Some(b'#') {
                // comment to end of line (only at command start — approx ok)
                while let Some(c) = self.peek() {
                    if c == b'\n' {
                        break;
                    }
                    self.bump();
                }
                continue;
            }
            break;
        }
        sep
    }

    /// Parse one command; None at EOF.
    fn parse_command(&mut self) -> Option<Command> {
        if self.pos >= self.s.len() {
            return None;
        }
        let line = self.line;
        let mut words = Vec::new();
        loop {
            self.skip_ws_sep();
            if self.pos >= self.s.len() {
                break;
            }
            // command separator inside word loop ends command
            if matches!(self.peek(), Some(b'\n' | b';')) {
                // peek without consuming: skip_ws_sep already consumed seps;
                // if we're here next char starts a word
            }
            match self.word() {
                Some(w) => words.push(w),
                None => break,
            }
            // after a word, whitespace ends it; check for separator
            let save = self.pos;
            let mut saw_sep = false;
            while matches!(self.peek(), Some(b' ' | b'\t' | b'\r')) {
                self.bump();
            }
            if self.peek() == Some(b'\n') || self.peek() == Some(b';') {
                saw_sep = true;
            }
            if saw_sep {
                self.pos = save; // let next parse_command handle sep
                break;
            }
            if self.pos >= self.s.len() {
                break;
            }
        }
        if words.is_empty() {
            // consume separator and retry via caller
            self.skip_ws_sep();
            if self.pos >= self.s.len() {
                return None;
            }
            return self.parse_command();
        }
        Some(Command { words, line })
    }

    /// Parse one word: literal/braced/quoted with substitutions.
    fn word(&mut self) -> Option<Word> {
        match self.peek()? {
            b'{' => {
                self.bump();
                let start = self.pos;
                let mut depth = 1;
                while self.pos < self.s.len() && depth > 0 {
                    match self.s[self.pos] {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        _ => {}
                    }
                    if depth > 0 {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&self.s[start..self.pos]).into_owned();
                if self.peek() == Some(b'}') {
                    self.bump();
                }
                Some(Word::Lit(text))
            }
            b'[' => {
                self.bump();
                let mut sub = Vec::new();
                // parse commands until matching ]
                loop {
                    self.skip_ws_sep();
                    if self.peek() == Some(b']') {
                        self.bump();
                        break;
                    }
                    if self.pos >= self.s.len() {
                        break;
                    }
                    // parse a command inside subst — reuse word-level parse
                    let mut words = Vec::new();
                    while let Some(w) = self.word() {
                        words.push(w);
                        // stop word loop at sep or ]
                        let mut j = self.pos;
                        while j < self.s.len() && matches!(self.s[j], b' ' | b'\t' | b'\r') {
                            j += 1;
                        }
                        if j >= self.s.len() || matches!(self.s[j], b'\n' | b';' | b']') {
                            break;
                        }
                        // continue words
                    }
                    if !words.is_empty() {
                        sub.push(Command {
                            words,
                            line: self.line,
                        });
                    } else {
                        break;
                    }
                    // consume separator if present
                    if self.peek() == Some(b'\n') || self.peek() == Some(b';') {
                        self.bump();
                    }
                }
                Some(Word::Subst(sub))
            }
            b'$' => {
                self.bump();
                let name = if self.peek() == Some(b'{') {
                    self.bump();
                    let start = self.pos;
                    while let Some(c) = self.peek() {
                        if c == b'}' {
                            break;
                        }
                        self.bump();
                    }
                    let v = String::from_utf8_lossy(&self.s[start..self.pos]).into_owned();
                    if self.peek() == Some(b'}') {
                        self.bump();
                    }
                    v
                } else {
                    let start = self.pos;
                    while let Some(c) = self.peek() {
                        if c.is_ascii_alphanumeric() || c == b'_' {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    String::from_utf8_lossy(&self.s[start..self.pos]).into_owned()
                };
                Some(Word::Var(name))
            }
            b'"' => {
                self.bump();
                // quoted: parse until closing quote, keeping substitutions
                let mut parts = Vec::new();
                let mut lit = String::new();
                while let Some(c) = self.peek() {
                    match c {
                        b'"' => {
                            self.bump();
                            break;
                        }
                        b'$' => {
                            if !lit.is_empty() {
                                parts.push(Word::Lit(std::mem::take(&mut lit)));
                            }
                            parts.push(self.word()?);
                        }
                        b'\\' => {
                            self.bump();
                            if let Some(e) = self.peek() {
                                lit.push(match e {
                                    b'n' => '\n',
                                    b't' => '\t',
                                    b'r' => '\r',
                                    other => other as char,
                                });
                                self.bump();
                            }
                        }
                        _ => {
                            lit.push(c as char);
                            self.bump();
                        }
                    }
                }
                if parts.is_empty() {
                    Some(Word::Lit(lit))
                } else {
                    if !lit.is_empty() {
                        parts.push(Word::Lit(lit));
                    }
                    // represent concatenation as Lit with marker? keep first+
                    // simplest: join literal parts, keep vars as separate words is
                    // wrong — return composite via Subst-like. For model
                    // purposes return Lit if single, else keep parts joined
                    // with \x01 separators is hacky — instead return Var? Use
                    // Lit of concatenated display.
                    let joined = parts
                        .iter()
                        .map(|w| match w {
                            Word::Lit(s) => s.clone(),
                            Word::Var(v) => format!("${v}"),
                            _ => String::new(),
                        })
                        .collect::<String>();
                    Some(Word::Lit(joined))
                }
            }
            b'\\' => {
                self.bump();
                let c = self.bump()?;
                Some(Word::Escape(match c {
                    b'n' => '\n',
                    b't' => '\t',
                    b'r' => '\r',
                    b' ' => ' ',
                    other => other as char,
                }))
            }
            _ => {
                // bare word until whitespace/;/]/}/newline
                let start = self.pos;
                while let Some(c) = self.peek() {
                    if matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b';' | b']' | b'}') {
                        break;
                    }
                    if matches!(c, b'$' | b'[' | b'{' | b'"') {
                        break;
                    }
                    self.pos += 1;
                }
                if self.pos == start {
                    return None;
                }
                Some(Word::Lit(
                    String::from_utf8_lossy(&self.s[start..self.pos]).into_owned(),
                ))
            }
        }
    }
}

// ---------- Tk widget tree ----------

/// Tk widget kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetKind {
    Toplevel,
    Frame,
    Button,
    Label,
    Entry,
    Text,
    Canvas,
    Listbox,
    Menu,
    MenuItem,
    Scale,
    Checkbutton,
    Radiobutton,
    Spinbox,
    Labelframe,
    PanedWindow,
    Notebook,
    Unknown,
}

impl WidgetKind {
    pub fn parse(name: &str) -> Self {
        match name {
            "toplevel" | "." => Self::Toplevel,
            "frame" => Self::Frame,
            "button" => Self::Button,
            "label" => Self::Label,
            "entry" => Self::Entry,
            "text" => Self::Text,
            "canvas" => Self::Canvas,
            "listbox" => Self::Listbox,
            "menu" => Self::Menu,
            "menubutton" => Self::Menu,
            "scale" => Self::Scale,
            "checkbutton" => Self::Checkbutton,
            "radiobutton" => Self::Radiobutton,
            "spinbox" => Self::Spinbox,
            "labelframe" => Self::Labelframe,
            "panedwindow" => Self::PanedWindow,
            "ttk::notebook" | "notebook" => Self::Notebook,
            _ => Self::Unknown,
        }
    }
}

/// Geometry manager spec.
#[derive(Debug, Clone, PartialEq)]
pub enum Geometry {
    /// `pack` options.
    Pack(BTreeMap<String, String>),
    /// `grid` options: row/col/rowspan/colspan/padx/pady/ipadx/ipady.
    Grid(BTreeMap<String, String>),
    /// `place` options: -x -y -relx -rely -anchor -width -height.
    Place(BTreeMap<String, String>),
    /// Not yet managed.
    Unmanaged,
}

/// A Tk widget.
#[derive(Debug, Clone)]
pub struct Widget {
    /// Tk path name: `.`, `.f`, `.f.b`, `.menu.file`.
    pub path: String,
    pub kind: WidgetKind,
    /// Parent path (`.` for toplevels).
    pub parent: String,
    /// Configure options.
    pub opts: BTreeMap<String, String>,
    /// Geometry manager assignment.
    pub geometry: Geometry,
    /// Children paths.
    pub children: Vec<String>,
    /// Bindings: event pattern → script.
    pub binds: Vec<(String, String)>,
    /// Widget variable name (`-variable`/`textvariable`).
    pub variable: Option<String>,
}

impl Widget {
    /// Widget name = last path component.
    pub fn name(&self) -> &str {
        self.path.rsplit('.').next().unwrap_or(&self.path)
    }
    pub fn opt(&self, key: &str) -> Option<&str> {
        self.opts.get(key).map(String::as_str)
    }
    pub fn is_mapped(&self) -> bool {
        !matches!(self.opt("-state").unwrap_or(""), "withdrawn" | "iconic")
    }
}

/// Tk interpreter state: widget database + option database + vars.
#[derive(Debug, Clone, Default)]
pub struct Tk {
    pub widgets: BTreeMap<String, Widget>,
    /// Tcl variables.
    pub vars: BTreeMap<String, String>,
    /// Option database: (widget-path-pattern, option) → value.
    /// `*` matches any path component.
    pub option_db: BTreeMap<(String, String), String>,
}

impl Tk {
    /// Create the root toplevel `.`.
    pub fn new() -> Self {
        let mut t = Self::default();
        t.widgets.insert(
            ".".to_string(),
            Widget {
                path: ".".to_string(),
                kind: WidgetKind::Toplevel,
                parent: String::new(),
                opts: BTreeMap::new(),
                geometry: Geometry::Unmanaged,
                children: Vec::new(),
                binds: Vec::new(),
                variable: None,
            },
        );
        t
    }

    /// Resolve a possibly-relative widget path against a master.
    /// `.f.b` absolute; `f.b` relative to `.`; inside `.x`, `y` → `.x.y`.
    pub fn resolve_path(&self, master: &str, path: &str) -> String {
        if path.starts_with('.') {
            path.to_string()
        } else if master == "." {
            format!(".{path}")
        } else {
            format!("{master}.{path}")
        }
    }

    /// Create a widget: `type path ?options…?` — path may be relative
    /// to `master` (usually `.`).
    pub fn create(
        &mut self,
        kind: WidgetKind,
        master: &str,
        path: &str,
        opts: BTreeMap<String, String>,
    ) -> Result<String, String> {
        let full = self.resolve_path(master, path);
        if self.widgets.contains_key(&full) {
            return Err(format!("window \"{full}\" already exists"));
        }
        // parent = longest existing prefix
        let parent = self
            .widgets
            .keys()
            .filter(|p| full.starts_with(&format!("{p}.")) || **p == ".")
            .max_by_key(|p| p.len())
            .cloned()
            .unwrap_or_else(|| ".".to_string());
        if let Some(pw) = self.widgets.get_mut(&parent) {
            pw.children.push(full.clone());
        }
        let variable = opts
            .get("-variable")
            .or_else(|| opts.get("-textvariable"))
            .cloned();
        self.widgets.insert(
            full.clone(),
            Widget {
                path: full.clone(),
                kind,
                parent,
                opts,
                geometry: Geometry::Unmanaged,
                children: Vec::new(),
                binds: Vec::new(),
                variable,
            },
        );
        Ok(full)
    }

    /// Configure widget options (`w configure ?opt val …?` or `w c`).
    pub fn configure(&mut self, path: &str, opts: &[(&str, &str)]) -> Result<(), String> {
        let w = self
            .widgets
            .get_mut(path)
            .ok_or_else(|| format!("bad window path name \"{path}\""))?;
        for (k, v) in opts {
            w.opts.insert((*k).to_string(), (*v).to_string());
        }
        Ok(())
    }

    /// Set geometry manager on a widget.
    pub fn manage(&mut self, path: &str, geo: Geometry) -> Result<(), String> {
        let w = self
            .widgets
            .get_mut(path)
            .ok_or_else(|| format!("bad window path name \"{path}\""))?;
        w.geometry = geo;
        Ok(())
    }

    /// `winfo children` — direct children in creation order.
    pub fn children(&self, path: &str) -> Vec<String> {
        self.widgets
            .get(path)
            .map(|w| w.children.clone())
            .unwrap_or_default()
    }

    /// Depth-first widget paths under `path`.
    pub fn descendants(&self, path: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![path.to_string()];
        while let Some(p) = stack.pop() {
            if let Some(w) = self.widgets.get(&p) {
                for c in w.children.iter().rev() {
                    out.push(c.clone());
                    stack.push(c.clone());
                }
            }
        }
        out
    }

    /// `bind` a widget event pattern to a script.
    pub fn bind(&mut self, path: &str, pattern: &str, script: &str) -> Result<(), String> {
        let w = self
            .widgets
            .get_mut(path)
            .ok_or_else(|| format!("bad window path name \"{path}\""))?;
        // replace existing binding for same pattern
        w.binds.retain(|(p, _)| p != pattern);
        w.binds.push((pattern.to_string(), script.to_string()));
        Ok(())
    }

    /// Find binding for an event on a widget (widget → class → all fallback).
    pub fn binding_for(&self, path: &str, event: &str) -> Option<String> {
        if let Some(w) = self.widgets.get(path) {
            for (pat, script) in &w.binds {
                if pat == event || pat == "<Any>" {
                    return Some(script.clone());
                }
            }
        }
        // class bindings: . → all widgets of same class share `.` binds
        self.widgets.get(".").and_then(|root| {
            root.binds
                .iter()
                .find(|(p, _)| p == event || p == "<Any>")
                .map(|(_, s)| s.clone())
        })
    }

    /// Set a Tcl variable.
    pub fn set_var(&mut self, name: &str, value: &str) {
        self.vars
            .insert(name.trim_start_matches('$').to_string(), value.to_string());
    }
    pub fn get_var(&self, name: &str) -> Option<&str> {
        self.vars
            .get(name.trim_start_matches('$'))
            .map(String::as_str)
    }

    /// Effective option: widget opts → option_db (pattern match) → default.
    pub fn effective_opt(&self, path: &str, opt: &str) -> Option<String> {
        if let Some(w) = self.widgets.get(path) {
            if let Some(v) = w.opts.get(opt) {
                return Some(v.clone());
            }
        }
        // option db: longest matching path pattern wins
        let mut best: Option<(&String, &String)> = None;
        for ((pat_path, pat_opt), val) in &self.option_db {
            if pat_opt != opt {
                continue;
            }
            if glob_match(pat_path, path) {
                let better = match best {
                    None => true,
                    Some((bp, _)) => pat_path.len() > bp.len(),
                };
                if better {
                    best = Some((pat_path, val));
                }
            }
        }
        best.map(|(_, v)| v.clone())
    }

    /// `winfo width/height` estimate from geometry + opts (model-level).
    pub fn mapped_widgets(&self) -> Vec<&Widget> {
        self.widgets
            .values()
            .filter(|w| w.is_mapped() && w.path != ".")
            .collect()
    }
}

/// Simple glob match: `*` matches any chars, rest literal.
fn glob_match(pat: &str, text: &str) -> bool {
    fn inner(p: &[u8], t: &[u8]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some(b'*') => (0..=t.len()).any(|i| inner(&p[1..], &t[i..])),
            Some(&c) => !t.is_empty() && t[0] == c && inner(&p[1..], &t[1..]),
        }
    }
    inner(pat.as_bytes(), text.as_bytes())
}

// ---------- executing a tk script ----------

/// Execute parsed Tcl commands against the Tk state (widget-creating
/// subset: `tk`, `toplevel`, `frame`, …, `pack`, `grid`, `place`,
/// `bind`, `set`, `configure`/`c`).
pub fn exec_tk(tk: &mut Tk, script: &str) -> Result<Vec<String>, String> {
    let cmds = parse_tcl(script);
    let mut results = Vec::new();
    for cmd in cmds {
        let name = cmd.name();
        match name {
            "set" => {
                let var = cmd.arg(1).unwrap_or("").trim_start_matches('$').to_string();
                let val = cmd.words.get(2).map(word_text).unwrap_or_default();
                tk.set_var(&var, &val);
            }
            "pack" | "grid" | "place" => {
                // args: widget paths then -options
                let mut opts = BTreeMap::new();
                let mut widgets = Vec::new();
                let mut i = 1;
                while i < cmd.words.len() {
                    let w = word_text(&cmd.words[i]);
                    if w.starts_with('-') {
                        let key = w.clone();
                        i += 1;
                        let val = if i < cmd.words.len() {
                            word_text(&cmd.words[i]).clone()
                        } else {
                            String::new()
                        };
                        opts.insert(key, val);
                    } else {
                        widgets.push(w);
                    }
                    i += 1;
                }
                for path in widgets {
                    let geo = match name {
                        "pack" => Geometry::Pack(opts.clone()),
                        "grid" => Geometry::Grid(opts.clone()),
                        _ => Geometry::Place(opts.clone()),
                    };
                    tk.manage(&path, geo)?;
                }
            }
            "bind" => {
                let widget = cmd.arg(1).unwrap_or(".");
                let event = cmd.arg(2).unwrap_or("");
                let script = cmd
                    .words
                    .iter()
                    .skip(3)
                    .map(word_text)
                    .collect::<Vec<_>>()
                    .join(" ");
                tk.bind(widget, event, &script)?;
            }
            "option" => {
                // option add * -opt value  (simplified): skip subcommand word
                let mut i = 2;
                while i + 2 < cmd.words.len() {
                    let pat = word_text(&cmd.words[i]).to_string();
                    let opt = word_text(&cmd.words[i + 1]).to_string();
                    let val = word_text(&cmd.words[i + 2]).to_string();
                    tk.option_db.insert((pat, opt), val);
                    i += 3;
                }
            }
            "winfo" => {
                // winfo children . → joined paths
                let w = cmd.arg(1).unwrap_or(".");
                results.push(tk.children(w).join(" "));
            }
            "destroy" => {
                let path = cmd.arg(1).unwrap_or("");
                // remove widget + descendants
                let mut to_del: Vec<String> = vec![path.to_string()];
                to_del.extend(tk.descendants(path));
                for d in to_del {
                    if let Some(w) = tk.widgets.remove(&d) {
                        if let Some(p) = tk.widgets.get_mut(&w.parent) {
                            p.children.retain(|c| c != &d);
                        }
                    }
                }
            }
            "exit" => {}
            _ => {
                // widget constructor: `type path ?opts…`
                let kind = WidgetKind::parse(name);
                if !matches!(kind, WidgetKind::Unknown) {
                    let path = cmd.arg(1).unwrap_or("");
                    if path.is_empty() {
                        return Err(format!("wrong # args: should be \"{name} path ?options?\""));
                    }
                    // options as -k v pairs
                    let mut opts = BTreeMap::new();
                    let mut i = 2;
                    while i < cmd.words.len() {
                        let k = word_text(&cmd.words[i]).to_string();
                        if k.starts_with('-') && i + 1 < cmd.words.len() {
                            opts.insert(k, word_text(&cmd.words[i + 1]).to_string());
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                    let full = tk.create(kind, ".", path, opts)?;
                    results.push(full);
                }
            }
        }
    }
    Ok(results)
}

/// Flatten a word to display text (vars → $name, subst → […]).
fn word_text(w: &Word) -> String {
    match w {
        Word::Lit(s) => s.clone(),
        Word::Var(v) => format!("${v}"),
        Word::Subst(cmds) => format!(
            "[{}]",
            cmds.iter()
                .map(|c| c.words.iter().map(word_text).collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
                .join("; ")
        ),
        Word::Escape(c) => c.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcl_commands() {
        let cmds = parse_tcl("set x 42\nbutton .b -text \"Hi $x\"\n");
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].name(), "set");
        assert_eq!(cmds[0].arg(1), Some("x"));
        assert_eq!(cmds[1].name(), "button");
        // quoted word with var → Lit containing joined text
        assert!(matches!(cmds[1].words[3], Word::Lit(ref s) if s.contains("Hi")));
    }

    #[test]
    fn tcl_subst_and_braces() {
        let cmds = parse_tcl("set y [expr {1 + 2}]\nif {$x > 0} { puts hi }");
        assert_eq!(cmds.len(), 2);
        match &cmds[0].words[2] {
            Word::Subst(sub) => assert_eq!(sub[0].name(), "expr"),
            other => panic!("expected subst, got {other:?}"),
        }
        assert_eq!(cmds[1].name(), "if");
    }

    #[test]
    fn widget_tree() {
        let mut tk = Tk::new();
        exec_tk(
            &mut tk,
            r#"
            frame .f -background blue
            button .f.b -text "OK" -command {exit}
            label .f.l -textvariable msg
            pack .f.b .f.l -side left
        "#,
        )
        .unwrap();
        assert!(tk.widgets.contains_key(".f"));
        assert!(tk.widgets.contains_key(".f.b"));
        assert_eq!(tk.widgets[".f.b"].kind, WidgetKind::Button);
        assert_eq!(tk.widgets[".f.b"].parent, ".f");
        assert_eq!(tk.children("."), vec![".f".to_string()]);
        assert_eq!(
            tk.children(".f"),
            vec![".f.b".to_string(), ".f.l".to_string()]
        );
        match &tk.widgets[".f.b"].geometry {
            Geometry::Pack(opts) => assert_eq!(opts.get("-side").map(String::as_str), Some("left")),
            other => panic!("expected pack, got {other:?}"),
        }
    }

    #[test]
    fn grid_and_bind() {
        let mut tk = Tk::new();
        exec_tk(
            &mut tk,
            r#"
            frame .g
            button .g.a -text A
            entry .g.e
            grid .g.a -row 0 -column 0
            grid .g.e -row 1 -column 0 -columnspan 2
            bind .g.a <Button-1> {puts clicked}
            set msg hello
        "#,
        )
        .unwrap();
        match &tk.widgets[".g.e"].geometry {
            Geometry::Grid(opts) => {
                assert_eq!(opts.get("-columnspan").map(String::as_str), Some("2"))
            }
            other => panic!("expected grid, got {other:?}"),
        }
        assert_eq!(
            tk.binding_for(".g.a", "<Button-1>").as_deref(),
            Some("puts clicked")
        );
        assert_eq!(tk.get_var("msg"), Some("hello"));
    }

    #[test]
    fn option_db_and_descendants() {
        let mut tk = Tk::new();
        exec_tk(
            &mut tk,
            r#"
            option add * -font {Sans 10}
            frame .a
            button .a.b
        "#,
        )
        .unwrap();
        assert_eq!(
            tk.effective_opt(".a.b", "-font").as_deref(),
            Some("Sans 10")
        );
        let desc = tk.descendants(".");
        assert!(desc.contains(&".a".to_string()));
        assert!(desc.contains(&".a.b".to_string()));
    }

    #[test]
    fn destroy_and_errors() {
        let mut tk = Tk::new();
        exec_tk(&mut tk, "frame .x\nbutton .x.y\n").unwrap();
        exec_tk(&mut tk, "destroy .x\n").unwrap();
        assert!(!tk.widgets.contains_key(".x.y"));
        assert!(exec_tk(&mut tk, "pack .nonexistent").is_err());
    }
}
