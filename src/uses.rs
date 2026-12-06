//! What a source file takes from outside itself: the names it imports, the
//! paths into other modules it writes out in place, and the types of its own
//! that implement or extend a type from elsewhere. Read from the same parse as
//! the definitions.
//!
//! This is the raw material of `monolit deps --seams`. It is kept per file and
//! knows nothing of repos: whether `tokio::io::AsyncRead` crosses a boundary
//! is settled later, against what each repo publishes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use crate::symbols::Lang;

/// A name from another module, written as the file's language writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Use {
    /// The module it comes from: `tokio::io`, `acme.models`, `@acme/ui-kit`.
    pub from: String,
    /// The name taken from there: `*` for all of them, empty for the module itself.
    pub name: String,
    /// Where the file first does so.
    pub line: usize,
}

/// A type defined in the file that implements or extends one from another module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extends {
    /// The type defined here.
    pub name: String,
    /// The module the other type comes from, and its name there.
    pub from: String,
    pub base: String,
    pub line: usize,
}

/// Everything `root` takes from other modules. Imports are read first, so that
/// a name used further down is known by where it came from, whatever the file
/// calls it.
pub fn collect(lang: Lang, root: Node, source: &[u8]) -> (Vec<Use>, Vec<Extends>) {
    let mut collector = Collector {
        source,
        imported: BTreeMap::new(),
        uses: BTreeMap::new(),
        extends: Vec::new(),
    };
    match lang {
        Lang::Rust => {
            walk(root, |node| collector.rust_import(node));
            walk(root, |node| collector.rust_use(node));
        }
        Lang::Python => {
            walk(root, |node| collector.python_import(node));
            walk(root, |node| collector.python_use(node));
        }
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            walk(root, |node| collector.script_import(node));
            walk(root, |node| collector.script_use(node));
        }
        Lang::Cpp => {}
    }
    let mut uses: Vec<Use> = collector
        .uses
        .into_iter()
        .map(|((from, name), line)| Use { from, name, line })
        .collect();
    uses.sort_by(|a, b| (a.line, &a.from, &a.name).cmp(&(b.line, &b.from, &b.name)));
    (uses, collector.extends)
}

/// Visit every node under `root`, parents first. `visit` says whether to go
/// on into the node's children. A loop, not recursion: generated code nests
/// deeper than a stack allows.
fn walk<'tree>(root: Node<'tree>, mut visit: impl FnMut(Node<'tree>) -> bool) {
    let mut cursor = root.walk();
    loop {
        if visit(cursor.node()) && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

/// Paths that start here stay inside the crate, or lead to the standard
/// library, which no workspace repo publishes.
const RUST_INSIDE: [&str; 7] = ["crate", "self", "super", "Self", "std", "core", "alloc"];

struct Collector<'a> {
    source: &'a [u8],
    /// What the file calls each thing it imported: the local name, then the
    /// module it came from and its name there (empty for a module as a whole).
    imported: BTreeMap<String, (String, String)>,
    /// (module, name) and the first line that uses it.
    uses: BTreeMap<(String, String), usize>,
    extends: Vec<Extends>,
}

impl<'a> Collector<'a> {
    fn text(&self, node: Node) -> &'a str {
        node.utf8_text(self.source).unwrap_or("")
    }

    fn line(node: Node) -> usize {
        node.start_position().row + 1
    }

    fn used(&mut self, from: &str, name: &str, node: Node) {
        let line = Self::line(node);
        self.uses
            .entry((from.to_string(), name.to_string()))
            .and_modify(|first| *first = line.min(*first))
            .or_insert(line);
    }

    fn extended(&mut self, name: &str, from: &str, base: &str, node: Node) {
        self.extends.push(Extends {
            name: name.to_string(),
            from: from.to_string(),
            base: base.to_string(),
            line: Self::line(node),
        });
    }

    /// Where a local name leads, if the file imported it: the module, and the
    /// name there.
    fn origin(&self, local: &str) -> Option<(&str, &str)> {
        self.imported
            .get(local)
            .map(|(from, name)| (from.as_str(), name.as_str()))
    }

    // ---- Rust ----

    fn rust_import(&mut self, node: Node<'a>) -> bool {
        if node.kind() != "use_declaration" {
            return true;
        }
        if let Some(argument) = node.child_by_field_name("argument") {
            self.rust_use_tree(argument, &[]);
        }
        false
    }

    /// One branch of a `use`: `prefix` is the path of the lists it sits in.
    fn rust_use_tree(&mut self, node: Node<'a>, prefix: &[&'a str]) {
        let under = |path: Option<Node<'a>>, collector: &Self| {
            let mut whole = prefix.to_vec();
            whole.extend(
                path.map(|path| collector.rust_path(path))
                    .unwrap_or_default(),
            );
            whole
        };
        match node.kind() {
            "use_list" => {
                let mut cursor = node.walk();
                for item in node.named_children(&mut cursor) {
                    self.rust_use_tree(item, prefix);
                }
            }
            "scoped_use_list" => {
                let path = under(node.child_by_field_name("path"), self);
                if let Some(list) = node.child_by_field_name("list") {
                    self.rust_use_tree(list, &path);
                }
            }
            "use_wildcard" => {
                let path = under(node.named_child(0), self);
                if rust_outside(&path) {
                    self.used(&path.join("::"), "*", node);
                }
            }
            "use_as_clause" => {
                let path = under(node.child_by_field_name("path"), self);
                let alias = node
                    .child_by_field_name("alias")
                    .map(|alias| self.text(alias));
                self.rust_imported(&path, alias, node);
            }
            _ => self.rust_imported(&under(Some(node), self), None, node),
        }
    }

    fn rust_imported(&mut self, path: &[&str], alias: Option<&str>, node: Node) {
        // `use a::b::{self}` imports the module `a::b` itself.
        let path = match path {
            [module @ .., "self"] if !module.is_empty() => module,
            path => path,
        };
        let Some((name, module)) = path.split_last().filter(|_| rust_outside(path)) else {
            return;
        };
        let (from, name) = match module {
            [] => (name.to_string(), ""),
            module => (module.join("::"), *name),
        };
        self.used(&from, name, node);
        let local = alias.unwrap_or(path[path.len() - 1]);
        if local != "_" {
            self.imported
                .insert(local.to_string(), (from, name.to_string()));
        }
    }

    /// The segments of a path: `tokio::io::AsyncRead`, with or without a leading `::`.
    fn rust_path(&self, node: Node<'a>) -> Vec<&'a str> {
        match node.kind() {
            "scoped_identifier" | "scoped_type_identifier" => {
                let mut path = node
                    .child_by_field_name("path")
                    .map(|path| self.rust_path(path))
                    .unwrap_or_default();
                path.extend(node.child_by_field_name("name").map(|name| self.text(name)));
                path
            }
            "generic_type" => node
                .child_by_field_name("type")
                .map(|inner| self.rust_path(inner))
                .unwrap_or_default(),
            "identifier" | "type_identifier" | "crate" | "self" | "super" => vec![self.text(node)],
            _ => Vec::new(),
        }
    }

    fn rust_use(&mut self, node: Node<'a>) -> bool {
        match node.kind() {
            "use_declaration" => false,
            "scoped_identifier" | "scoped_type_identifier" => {
                let path = self.rust_path(node);
                self.rust_written_out(&path, node);
                false
            }
            "impl_item" => {
                self.rust_impl(node);
                true
            }
            // A macro's arguments are not parsed, but paths in them read the same.
            "token_tree" => {
                let mut cursor = node.walk();
                let mut path: Vec<&str> = Vec::new();
                let mut joined = false;
                for token in node.children(&mut cursor) {
                    match token.kind() {
                        "identifier" if path.is_empty() || joined => {
                            path.push(self.text(token));
                            joined = false;
                        }
                        "::" if !path.is_empty() && !joined => joined = true,
                        kind => {
                            self.rust_written_out(&path, token);
                            path.clear();
                            joined = false;
                            if kind == "identifier" {
                                path.push(self.text(token));
                            }
                        }
                    }
                }
                self.rust_written_out(&path, node);
                true
            }
            _ => true,
        }
    }

    /// A path written where it is used, such as `tokio::spawn(..)`. Only one that
    /// starts at a crate or a module counts: `Vec::new` and `Kind::Variant`
    /// start at a type.
    fn rust_written_out(&mut self, path: &[&str], node: Node) {
        let Some(root) = path.first().filter(|_| path.len() > 1) else {
            return;
        };
        if !root.starts_with(|first: char| first.is_ascii_lowercase()) {
            return;
        }
        let mut whole: Vec<&str> = match self.origin(root) {
            Some((from, "")) => from.split("::").collect(),
            Some((from, name)) => from.split("::").chain([name]).collect(),
            None if rust_outside(path) => vec![root],
            None => return,
        };
        whole.extend(&path[1..]);
        let Some((name, module)) = whole.split_last() else {
            return;
        };
        let (from, name) = (module.join("::"), name.to_string());
        self.used(&from, &name, node);
    }

    /// `impl Trait for Type`, where the trait comes from another module.
    fn rust_impl(&mut self, node: Node<'a>) {
        let (Some(of), Some(by)) = (
            node.child_by_field_name("trait"),
            node.child_by_field_name("type"),
        ) else {
            return;
        };
        let path = self.rust_path(of);
        let (from, base) = match path.as_slice() {
            [] => return,
            [name] => match self.origin(name) {
                Some((from, base)) if !base.is_empty() => (from.to_string(), base.to_string()),
                _ => return,
            },
            [module @ .., name] => {
                let from = match self.origin(module[0]) {
                    Some((from, "")) => from.to_string(),
                    Some((from, name)) => format!("{from}::{name}"),
                    None if rust_outside(module) => module[0].to_string(),
                    None => return,
                };
                let rest: Vec<&str> = [from.as_str()]
                    .into_iter()
                    .chain(module[1..].iter().copied())
                    .collect();
                (rest.join("::"), name.to_string())
            }
        };
        // `Cursor<T>`, `&mut Cursor`, `io::Cursor`: the type's own name.
        let by = self.text(by);
        let by = by.split('<').next().unwrap_or_default();
        let by = by.trim_start_matches(['&', ' ']).trim_start_matches("mut ");
        let by = by.rsplit("::").next().unwrap_or_default().trim();
        if !by.is_empty() {
            self.extended(by, &from, &base, node);
        }
    }

    // ---- Python ----

    fn python_import(&mut self, node: Node<'a>) -> bool {
        match node.kind() {
            "import_statement" => {
                let mut cursor = node.walk();
                for name in node.children_by_field_name("name", &mut cursor) {
                    let (module, alias) = self.python_aliased(name);
                    self.used(module, "", name);
                    // `import a.b.c` binds `a`; `import a.b.c as d` binds `d` to the module.
                    let (local, module) = match alias {
                        Some(alias) => (alias, module),
                        None => {
                            let top = module.split('.').next().unwrap_or_default();
                            (top, top)
                        }
                    };
                    self.imported
                        .insert(local.to_string(), (module.to_string(), String::new()));
                }
                false
            }
            "import_from_statement" => {
                // `from . import x` stays inside the package.
                let Some(module) = node
                    .child_by_field_name("module_name")
                    .filter(|module| module.kind() == "dotted_name")
                    .map(|module| self.text(module))
                else {
                    return false;
                };
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if child.kind() == "wildcard_import" {
                        self.used(module, "*", child);
                    }
                }
                let mut cursor = node.walk();
                for name in node.children_by_field_name("name", &mut cursor) {
                    let (name_there, alias) = self.python_aliased(name);
                    self.used(module, name_there, name);
                    self.imported.insert(
                        alias.unwrap_or(name_there).to_string(),
                        (module.to_string(), name_there.to_string()),
                    );
                }
                false
            }
            _ => true,
        }
    }

    /// `a.b` or `a.b as c`: the name, and what the file calls it instead.
    fn python_aliased(&self, node: Node<'a>) -> (&'a str, Option<&'a str>) {
        match node.kind() {
            "aliased_import" => (
                node.child_by_field_name("name")
                    .map_or("", |name| self.text(name)),
                node.child_by_field_name("alias")
                    .map(|alias| self.text(alias)),
            ),
            _ => (self.text(node), None),
        }
    }

    fn python_use(&mut self, node: Node<'a>) -> bool {
        match node.kind() {
            "import_statement" | "import_from_statement" => false,
            "attribute" => match self.python_dotted(node) {
                Some((from, name)) if !from.is_empty() => {
                    // Only what hangs off a module: `Item.parse` hangs off a class.
                    let off_a_module = self
                        .text(node)
                        .starts_with(|first: char| first.is_lowercase() || first == '_');
                    if off_a_module {
                        self.used(&from, &name, node);
                    }
                    false
                }
                // Not a chain of plain names: something inside it may be one.
                _ => true,
            },
            "class_definition" => {
                let name = node.child_by_field_name("name").map(|name| self.text(name));
                let bases = node.child_by_field_name("superclasses");
                if let (Some(name), Some(bases)) = (name, bases) {
                    let mut cursor = bases.walk();
                    for base in bases.named_children(&mut cursor) {
                        // `Generic[T]` is `Generic`.
                        let base = match base.kind() {
                            "subscript" => base.child_by_field_name("value").unwrap_or(base),
                            _ => base,
                        };
                        if let Some((from, base_name)) = self.python_dotted(base)
                            && !from.is_empty()
                        {
                            self.extended(name, &from, &base_name, base);
                        }
                    }
                }
                true
            }
            _ => true,
        }
    }

    /// A name, or names joined by dots, that starts at something the file
    /// imported: the module it leads into, and the last name. `None` when it
    /// starts anywhere else.
    fn python_dotted(&self, node: Node<'a>) -> Option<(String, String)> {
        let mut names = Vec::new();
        let mut current = node;
        loop {
            match current.kind() {
                "identifier" => {
                    names.push(self.text(current));
                    break;
                }
                "attribute" => {
                    names.push(self.text(current.child_by_field_name("attribute")?));
                    current = current.child_by_field_name("object")?;
                }
                _ => return None,
            }
        }
        names.reverse();
        let (from, name) = self.origin(names[0])?;
        let mut whole: Vec<&str> = from.split('.').collect();
        if !name.is_empty() {
            whole.push(name);
        }
        whole.extend(&names[1..]);
        let (last, module) = whole.split_last()?;
        Some((module.join("."), last.to_string()))
    }

    // ---- TypeScript and JavaScript ----

    /// The package or path between the quotes of an import, unless it points
    /// inside the package it is written in.
    fn script_source(&self, node: Node<'a>) -> Option<&'a str> {
        let source = self.text(node).trim_matches(['"', '\'', '`']);
        (!source.is_empty() && !source.starts_with(['.', '/'])).then_some(source)
    }

    fn script_import(&mut self, node: Node<'a>) -> bool {
        match node.kind() {
            "import_statement" => {
                let Some(source) = node
                    .child_by_field_name("source")
                    .and_then(|source| self.script_source(source))
                else {
                    return false;
                };
                let mut cursor = node.walk();
                let clause = node
                    .named_children(&mut cursor)
                    .find(|child| child.kind() == "import_clause");
                let Some(clause) = clause else {
                    self.used(source, "", node);
                    return false;
                };
                let mut cursor = clause.walk();
                for part in clause.named_children(&mut cursor) {
                    match part.kind() {
                        "identifier" => self.script_imported(source, "default", None, part),
                        "namespace_import" => {
                            self.used(source, "*", part);
                            if let Some(local) = part.named_child(0) {
                                self.imported.insert(
                                    self.text(local).to_string(),
                                    (source.to_string(), String::new()),
                                );
                            }
                        }
                        "named_imports" => self.script_specifiers(source, part, true),
                        _ => {}
                    }
                }
                false
            }
            // `export { a } from "pkg"` and `export * from "pkg"` pass names on.
            "export_statement" => {
                let Some(source) = node
                    .child_by_field_name("source")
                    .and_then(|source| self.script_source(source))
                else {
                    return true;
                };
                let mut cursor = node.walk();
                let clause = node
                    .named_children(&mut cursor)
                    .find(|child| child.kind() == "export_clause");
                match clause {
                    Some(clause) => self.script_specifiers(source, clause, false),
                    None => self.used(source, "*", node),
                }
                false
            }
            "call_expression" => {
                self.script_required(node);
                true
            }
            _ => true,
        }
    }

    /// The `a, b as c` of an import or an export. Only an import gives the
    /// file a name of its own for what it takes.
    fn script_specifiers(&mut self, source: &str, list: Node<'a>, binds: bool) {
        let mut cursor = list.walk();
        for specifier in list.named_children(&mut cursor) {
            let Some(name) = specifier.child_by_field_name("name") else {
                continue;
            };
            let name = self.text(name).trim_matches(['"', '\'']);
            let alias = specifier
                .child_by_field_name("alias")
                .map(|alias| self.text(alias));
            if binds {
                self.script_imported(source, name, alias, specifier);
            } else {
                self.used(source, name, specifier);
            }
        }
    }

    fn script_imported(&mut self, source: &str, name: &str, alias: Option<&str>, node: Node<'a>) {
        self.used(source, name, node);
        // A default import has no name of its own but the one the file gives it.
        let local = alias.unwrap_or(if name == "default" {
            self.text(node)
        } else {
            name
        });
        self.imported
            .insert(local.to_string(), (source.to_string(), name.to_string()));
    }

    /// `require("pkg")` and `import("pkg")`, and the names a `const` takes from one.
    fn script_required(&mut self, call: Node<'a>) {
        let loads = call
            .child_by_field_name("function")
            .is_some_and(|function| {
                function.kind() == "import" || self.text(function) == "require"
            });
        let source = call
            .child_by_field_name("arguments")
            .and_then(|arguments| arguments.named_child(0))
            .filter(|argument| argument.kind() == "string")
            .and_then(|argument| self.script_source(argument));
        let Some(source) = source.filter(|_| loads) else {
            return;
        };
        let target = call
            .parent()
            .filter(|parent| parent.kind() == "variable_declarator")
            .and_then(|declarator| declarator.child_by_field_name("name"));
        match target {
            Some(whole) if whole.kind() == "identifier" => {
                self.used(source, "", call);
                self.imported.insert(
                    self.text(whole).to_string(),
                    (source.to_string(), String::new()),
                );
            }
            Some(pattern) if pattern.kind() == "object_pattern" => {
                let mut cursor = pattern.walk();
                for part in pattern.named_children(&mut cursor) {
                    match part.kind() {
                        "shorthand_property_identifier_pattern" => {
                            self.script_imported(source, self.text(part), None, part)
                        }
                        "pair_pattern" => {
                            let key = part.child_by_field_name("key").map(|key| self.text(key));
                            let value = part
                                .child_by_field_name("value")
                                .filter(|value| value.kind() == "identifier")
                                .map(|value| self.text(value));
                            if let Some(key) = key {
                                self.script_imported(source, key, value, part);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => self.used(source, "", call),
        }
    }

    fn script_use(&mut self, node: Node<'a>) -> bool {
        match node.kind() {
            "import_statement" => false,
            // `ns.thing` and `ns.Type`, where `ns` is a package as a whole.
            "member_expression" | "nested_type_identifier" => {
                if let Some((from, name)) = self.script_member(node) {
                    self.used(&from, &name, node);
                    return false;
                }
                true
            }
            "class_declaration" | "abstract_class_declaration" | "class" => {
                let mut cursor = node.walk();
                let heritage = node
                    .named_children(&mut cursor)
                    .find(|child| child.kind() == "class_heritage");
                if let (Some(name), Some(heritage)) = (node.child_by_field_name("name"), heritage) {
                    let name = self.text(name);
                    let mut cursor = heritage.walk();
                    for part in heritage.named_children(&mut cursor) {
                        match part.kind() {
                            "extends_clause" | "implements_clause" => self.script_bases(name, part),
                            // JavaScript puts the class extended straight in.
                            _ => self.script_base(name, part),
                        }
                    }
                }
                true
            }
            "interface_declaration" => {
                let mut cursor = node.walk();
                let extends = node
                    .named_children(&mut cursor)
                    .find(|child| child.kind() == "extends_type_clause");
                if let (Some(name), Some(extends)) = (node.child_by_field_name("name"), extends) {
                    self.script_bases(self.text(name), extends);
                }
                true
            }
            _ => true,
        }
    }

    fn script_bases(&mut self, name: &str, clause: Node<'a>) {
        let mut cursor = clause.walk();
        for base in clause.named_children(&mut cursor) {
            if base.kind() != "type_arguments" {
                self.script_base(name, base);
            }
        }
    }

    fn script_base(&mut self, name: &str, base: Node<'a>) {
        // `Base<T>` is `Base`.
        let base = match base.kind() {
            "generic_type" => base.child_by_field_name("name").unwrap_or(base),
            _ => base,
        };
        let found = match base.kind() {
            "identifier" | "type_identifier" => {
                let local = self.text(base);
                match self.origin(local) {
                    // A default export is known only by what the file calls it.
                    Some((from, "default")) => Some((from.to_string(), local.to_string())),
                    Some((from, there)) if !there.is_empty() => {
                        Some((from.to_string(), there.to_string()))
                    }
                    _ => None,
                }
            }
            _ => self.script_member(base),
        };
        if let Some((from, base_name)) = found {
            self.extended(name, &from, &base_name, base);
        }
    }

    /// `ns.name`, where `ns` stands for a whole package: the package and the name.
    fn script_member(&self, node: Node<'a>) -> Option<(String, String)> {
        let (object, name) = match node.kind() {
            "member_expression" => ("object", "property"),
            "nested_type_identifier" => ("module", "name"),
            _ => return None,
        };
        let object = node
            .child_by_field_name(object)
            .filter(|object| object.kind() == "identifier")?;
        let name = self.text(node.child_by_field_name(name)?);
        match self.origin(self.text(object))? {
            (from, "" | "default") => Some((from.to_string(), name.to_string())),
            _ => None,
        }
    }
}

/// Whether a Rust path leads out of the crate it is written in, to somewhere
/// a repo could publish.
fn rust_outside(path: &[&str]) -> bool {
    path.first().is_some_and(|root| !RUST_INSIDE.contains(root))
}

#[cfg(test)]
mod tests {
    use crate::symbols::extract;

    /// `module name` for every use, or `module name @line` with `lines`.
    fn uses(path: &str, source: &str) -> Vec<String> {
        extract(path, source.as_bytes())
            .uses
            .into_iter()
            .map(|used| {
                format!("{} {}", used.from, used.name)
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    /// `Type: module Base` for every type that builds on one from elsewhere.
    fn extends(path: &str, source: &str) -> Vec<String> {
        extract(path, source.as_bytes())
            .extends
            .into_iter()
            .map(|extends| format!("{}: {} {}", extends.name, extends.from, extends.base))
            .collect()
    }

    #[test]
    fn rust_imports_are_read_through_lists_aliases_and_globs() {
        let source = r#"
use std::fmt;
use crate::routes::Route;
use super::helper;
use tokio::io::{self, AsyncRead, AsyncWrite as W};
use tower::*;
use ::h2::client;
use bytes;
pub use http::{header::{HeaderMap, HeaderName}, *};
use tower::Service as _;
"#;
        assert_eq!(
            uses("lib.rs", source),
            [
                "tokio io",
                "tokio::io AsyncRead",
                "tokio::io AsyncWrite",
                "tower *",
                "h2 client",
                "bytes",
                "http *",
                "http::header HeaderMap",
                "http::header HeaderName",
                "tower Service",
            ],
            "nothing from the crate itself or the standard library"
        );
    }

    #[test]
    fn rust_paths_written_in_place_count_and_follow_what_was_imported() {
        let source = r#"
use tokio::io;
use http::StatusCode;
mod local { pub fn go() {} }

fn f() {
    let x: tokio::sync::Mutex<bytes::Bytes> = tokio::spawn(g());
    ::h2::go();
    let _ = http::header::CONTENT_TYPE;
    let _ = io::AsyncReadExt::read(&mut x);
    let _ = StatusCode::OK;
    let _ = Vec::<u8>::new();
    let _ = Self::helper();
    let _ = std::mem::take(&mut x);
    let _ = crate::routes::go();
    tracing::info!("x {}", tokio::time::now());
    assert_eq!(bytes::Bytes::new(), other);
}
"#;
        assert_eq!(
            uses("lib.rs", source),
            [
                "tokio io",
                "http StatusCode",
                "bytes Bytes",
                "tokio spawn",
                "tokio::sync Mutex",
                "h2 go",
                "http::header CONTENT_TYPE",
                "tokio::io::AsyncReadExt read",
                "tokio::time now",
                "tracing info",
                "bytes::Bytes new",
            ],
            "a path that starts at a type, such as `StatusCode::OK`, says nothing new"
        );
    }

    #[test]
    fn rust_trait_impls_name_the_trait_by_where_it_comes_from() {
        let source = r#"
use bytes::Buf;
use tower::Service as Svc;
use tokio::io;
use std::fmt::Display;

struct Cursor<T>(T);
impl<T> Buf for Cursor<T> {}
impl Svc<Request> for Mock {}
impl io::AsyncRead for &mut Stream {}
impl hyper::rt::Read for wrap::Stream {}
impl Display for Cursor<u8> {}
impl Local for Cursor<u8> {}
impl Cursor<u8> {}
#[cfg(test)]
mod tests {
    use super::*;
    impl Buf for Fake {}
}
"#;
        assert_eq!(
            extends("lib.rs", source),
            [
                "Cursor: bytes Buf",
                "Mock: tower Service",
                "Stream: tokio::io AsyncRead",
                "Stream: hyper::rt Read",
                "Fake: bytes Buf",
            ],
            "by the trait's own name, whatever the file calls it"
        );
    }

    #[test]
    fn python_imports_and_what_hangs_off_an_imported_module() {
        let source = r#"
import json
import acme.models
import numpy as np, os
from acme.core import Base as B, Thing
from acme import util
from . import sibling
from .local import helper
from acme.everything import *

def run():
    from acme.lazy import late
    item = acme.models.Item(1)
    np.linalg.norm(item)
    util.clean(item)
    Thing.build()
    item.save().done
    sibling.go()
"#;
        assert_eq!(
            uses("run.py", source),
            [
                "json",
                "acme.models",
                "numpy",
                "os",
                "acme.core Base",
                "acme.core Thing",
                "acme util",
                "acme.everything *",
                "acme.lazy late",
                "acme.models Item",
                "numpy.linalg norm",
                "acme.util clean",
            ],
            "relative imports stay inside the package"
        );
    }

    #[test]
    fn python_classes_name_their_bases_by_where_they_come_from() {
        let source = r#"
from typing import Generic
from acme.core import Base as B, Mixin
from acme import models
import acme.proto

class Local: ...
class Client(B, models.Shared, Generic[T], Local, metaclass=Meta): ...
class Typed(acme.proto.Speaks[T], Mixin): ...
"#;
        assert_eq!(
            extends("client.py", source),
            [
                "Client: acme.core Base",
                "Client: acme.models Shared",
                "Client: typing Generic",
                "Typed: acme.proto Speaks",
                "Typed: acme.core Mixin",
            ]
        );
    }

    #[test]
    fn typescript_imports_exports_and_requires() {
        let source = r#"
import D, { A, B as C } from "pkg";
import * as ns from "@acme/ui-kit";
import type { T } from "pkg/sub";
import "side-effect";
import { local } from "./local";
export { X, Y as Z } from "pkg";
export * from "pkg2";
const { a, b: c } = require("old");
const whole = require("older");
const lazy = await import("lazy");

const made: ns.Kind = ns.make(whole.thing, D.helper, A.field);
"#;
        assert_eq!(
            uses("main.ts", source),
            [
                "pkg A",
                "pkg B",
                "pkg default",
                "@acme/ui-kit *",
                "pkg/sub T",
                "side-effect",
                "pkg X",
                "pkg Y",
                "pkg2 *",
                "old a",
                "old b",
                "older",
                "lazy",
                "@acme/ui-kit Kind",
                "@acme/ui-kit make",
                "older thing",
                "pkg helper",
            ],
            "nothing from a relative path"
        );
    }

    #[test]
    fn script_classes_and_interfaces_name_what_they_build_on() {
        let source = r#"
import Base, { ApiClient as Api, Runner } from "frontend";
import * as kit from "@acme/ui-kit";
import { Local } from "./local";

class Admin extends Api implements Runner, kit.Other<T> {}
interface Mine extends Runner, kit.Deep {}
abstract class Q extends kit.Widget<T> {}
class Plain extends Base {}
class Here extends Local {}
"#;
        assert_eq!(
            extends("admin.ts", source),
            [
                "Admin: frontend ApiClient",
                "Admin: frontend Runner",
                "Admin: @acme/ui-kit Other",
                "Mine: frontend Runner",
                "Mine: @acme/ui-kit Deep",
                "Q: @acme/ui-kit Widget",
                "Plain: frontend Base",
            ]
        );
        let javascript = "const kit = require(\"@acme/ui-kit\");\nconst { Base } = require(\"frontend\");\nclass A extends kit.Widget {}\nclass B extends Base {}\n";
        assert_eq!(
            extends("admin.js", javascript),
            ["A: @acme/ui-kit Widget", "B: frontend Base"]
        );
    }

    #[test]
    fn a_use_is_kept_once_with_its_first_line() {
        let found = extract(
            "lib.rs",
            b"fn a() { tokio::spawn(x); }\nfn b() { tokio::spawn(y); }\nuse tokio::spawn;\n",
        )
        .uses;
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].from.as_str(), found[0].line), ("tokio", 1));
    }
}
