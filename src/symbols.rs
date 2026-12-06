//! Extracts the definitions of a source file with tree-sitter: what is defined,
//! where, with what signature, and whether it is part of the file's public surface.
//! The same parse yields what the file takes from other modules (`uses.rs`).

use serde::{Deserialize, Serialize};
use tree_sitter::{Language, Node, Parser};

use crate::uses::{self, Extends, Use};

const MAX_SIGNATURE_CHARS: usize = 160;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Symbol {
    /// Language-neutral kind: fn, method, struct, class, enum, trait, interface, type, const, ...
    pub kind: String,
    /// Name, qualified by its container where there is one (`Item::new`, `Client.health`).
    pub name: String,
    pub line: usize,
    /// The declaration up to its body, on one line.
    pub signature: String,
    pub public: bool,
}

/// What one parse of a source file yields.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parsed {
    /// What the file defines.
    pub symbols: Vec<Symbol>,
    /// What it takes from other modules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<Use>,
    /// Which of its types implement or extend one from another module.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extends: Vec<Extends>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Python,
    TypeScript,
    Tsx,
    JavaScript,
    Cpp,
}

impl Lang {
    pub fn of(path: &str) -> Option<Self> {
        if path.ends_with(".min.js") {
            return None;
        }
        Some(match path.rsplit_once('.')?.1 {
            "rs" => Self::Rust,
            "py" | "pyi" => Self::Python,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "js" | "mjs" | "cjs" | "jsx" => Self::JavaScript,
            // The C++ grammar also parses C well enough for top-level declarations.
            "c" | "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => Self::Cpp,
            _ => return None,
        })
    }

    fn grammar(self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
        }
    }
}

/// Whether `extract` understands this file type.
pub fn supported(path: &str) -> bool {
    Lang::of(path).is_some()
}

/// The language a supported file is written in, as shown to readers.
pub fn language(path: &str) -> Option<&'static str> {
    Lang::of(path).map(|lang| match lang {
        Lang::Rust => "Rust",
        Lang::Python => "Python",
        Lang::TypeScript | Lang::Tsx => "TypeScript",
        Lang::JavaScript => "JavaScript",
        Lang::Cpp => "C/C++",
    })
}

/// What `source` defines and takes from elsewhere. Unparseable input yields
/// whatever could be recovered.
pub fn extract(path: &str, source: &[u8]) -> Parsed {
    let Some(lang) = Lang::of(path) else {
        return Parsed::default();
    };
    let mut parser = Parser::new();
    if parser.set_language(&lang.grammar()).is_err() {
        return Parsed::default();
    }
    let Some(tree) = parser.parse(source, None) else {
        return Parsed::default();
    };
    let mut collector = Collector {
        source,
        symbols: Vec::new(),
    };
    let root = tree.root_node();
    match lang {
        Lang::Rust => collector.rust(root, "", true),
        Lang::Python => collector.python(root, None),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => collector.script(root),
        Lang::Cpp => collector.cpp(root, ""),
    }
    let (uses, extends) = uses::collect(lang, root, source);
    Parsed {
        symbols: collector.symbols,
        uses,
        extends,
    }
}

struct Collector<'a> {
    source: &'a [u8],
    symbols: Vec<Symbol>,
}

impl<'a> Collector<'a> {
    fn text(&self, node: Node) -> &'a str {
        node.utf8_text(self.source).unwrap_or("")
    }

    fn name_of(&self, node: Node) -> Option<&'a str> {
        node.child_by_field_name("name").map(|name| self.text(name))
    }

    /// The node's text up to the first of the `cut` fields (usually its body), on one line.
    fn signature(&self, node: Node, cut: &[&str]) -> String {
        let end = cut
            .iter()
            .filter_map(|field| node.child_by_field_name(field))
            .map(|child| child.start_byte())
            .min()
            .unwrap_or(node.end_byte());
        one_line(&String::from_utf8_lossy(
            &self.source[node.start_byte()..end],
        ))
    }

    fn push(&mut self, kind: &str, name: String, node: Node, signature: String, public: bool) {
        let line = node.start_position().row + 1;
        self.symbols.push(Symbol {
            kind: kind.to_string(),
            name,
            line,
            signature,
            public,
        });
    }

    // ---- Rust ----

    /// `visible` is false inside a module that is not itself public.
    fn rust(&mut self, parent: Node, scope: &str, visible: bool) {
        let mut cursor = parent.walk();
        for node in parent.named_children(&mut cursor) {
            let kind = match node.kind() {
                "function_item" | "function_signature_item" => "fn",
                "struct_item" => "struct",
                "enum_item" => "enum",
                "union_item" => "union",
                "trait_item" => "trait",
                "type_item" => "type",
                "const_item" => "const",
                "static_item" => "static",
                "macro_definition" => "macro",
                "mod_item" => "mod",
                "impl_item" => {
                    self.rust_impl(node, scope, visible);
                    continue;
                }
                _ => continue,
            };
            let Some(name) = self.name_of(node) else {
                continue;
            };
            match kind {
                // `mod x;` only points at another file, and inline test modules are noise.
                "mod" => {
                    if let Some(body) = node.child_by_field_name("body")
                        && !matches!(name, "tests" | "test")
                    {
                        let visible = visible && self.is_pub(node);
                        self.rust(body, &format!("{scope}{name}::"), visible);
                    }
                }
                "macro" => {
                    let exported = self.has_macro_export(node);
                    self.push(
                        kind,
                        format!("{scope}{name}"),
                        node,
                        format!("macro_rules! {name}"),
                        exported,
                    );
                }
                _ => {
                    let public = visible && self.is_pub(node);
                    let signature = self.signature(node, &["body", "value"]);
                    self.push(kind, format!("{scope}{name}"), node, signature, public);
                }
            }
        }
    }

    fn rust_impl(&mut self, node: Node, scope: &str, visible: bool) {
        // A trait impl restates the trait's interface; only inherent methods add API.
        if node.child_by_field_name("trait").is_some() {
            return;
        }
        let (Some(ty), Some(body)) = (
            node.child_by_field_name("type"),
            node.child_by_field_name("body"),
        ) else {
            return;
        };
        let ty = self.text(ty).split('<').next().unwrap_or_default();
        let mut cursor = body.walk();
        for item in body.named_children(&mut cursor) {
            if item.kind() != "function_item" {
                continue;
            }
            let Some(name) = self.name_of(item) else {
                continue;
            };
            let signature = self.signature(item, &["body"]);
            self.push(
                "method",
                format!("{scope}{ty}::{name}"),
                item,
                signature,
                visible && self.is_pub(item),
            );
        }
    }

    /// Plain `pub`. `pub(crate)` and its relatives are visible inside the crate only.
    fn is_pub(&self, node: Node) -> bool {
        let mut cursor = node.walk();
        node.children(&mut cursor)
            .any(|child| child.kind() == "visibility_modifier" && self.text(child) == "pub")
    }

    fn has_macro_export(&self, node: Node) -> bool {
        let mut previous = node.prev_named_sibling();
        while let Some(sibling) = previous {
            match sibling.kind() {
                "attribute_item" if self.text(sibling).contains("macro_export") => return true,
                "attribute_item" | "line_comment" | "block_comment" => {
                    previous = sibling.prev_named_sibling()
                }
                _ => break,
            }
        }
        false
    }

    // ---- Python ----

    fn python(&mut self, parent: Node, class: Option<&str>) {
        let mut cursor = parent.walk();
        for child in parent.named_children(&mut cursor) {
            let node = match child.kind() {
                "decorated_definition" => match child.child_by_field_name("definition") {
                    Some(definition) => definition,
                    None => continue,
                },
                _ => child,
            };
            match node.kind() {
                "function_definition" => {
                    let Some(name) = self.name_of(node) else {
                        continue;
                    };
                    let public = !name.starts_with('_') || name == "__init__";
                    let signature = self.signature(node, &["body"]);
                    match class {
                        Some(class) => {
                            self.push("method", format!("{class}.{name}"), node, signature, public)
                        }
                        None => self.push("fn", name.to_string(), node, signature, public),
                    }
                }
                "class_definition" if class.is_none() => {
                    let Some(name) = self.name_of(node) else {
                        continue;
                    };
                    let signature = self.signature(node, &["body"]);
                    self.push(
                        "class",
                        name.to_string(),
                        node,
                        signature,
                        !name.starts_with('_'),
                    );
                    if let Some(body) = node.child_by_field_name("body") {
                        self.python(body, Some(name));
                    }
                }
                "expression_statement" if class.is_none() => self.python_constant(node),
                _ => {}
            }
        }
    }

    /// Module-level `UPPER_CASE = ...` assignments are Python's constants by convention.
    fn python_constant(&mut self, statement: Node) {
        let Some(assignment) = statement
            .named_child(0)
            .filter(|node| node.kind() == "assignment")
        else {
            return;
        };
        let Some(left) = assignment
            .child_by_field_name("left")
            .filter(|node| node.kind() == "identifier")
        else {
            return;
        };
        let name = self.text(left);
        let upper = name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if upper && name.chars().any(|c| c.is_ascii_uppercase()) {
            let signature = self.signature(assignment, &["right"]);
            self.push(
                "const",
                name.to_string(),
                assignment,
                signature,
                !name.starts_with('_'),
            );
        }
    }

    // ---- TypeScript and JavaScript ----

    fn script(&mut self, parent: Node) {
        let mut cursor = parent.walk();
        for child in parent.named_children(&mut cursor) {
            if child.kind() != "export_statement" {
                self.script_declaration(child, false);
            } else if let Some(declaration) = child.child_by_field_name("declaration") {
                self.script_declaration(declaration, true);
            }
        }
    }

    fn script_declaration(&mut self, node: Node, exported: bool) {
        let kind = match node.kind() {
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                "fn"
            }
            "class_declaration" | "abstract_class_declaration" => "class",
            "interface_declaration" => "interface",
            "type_alias_declaration" => "type",
            "enum_declaration" => "enum",
            "internal_module" | "module" => "namespace",
            "lexical_declaration" | "variable_declaration" => {
                return self.script_variables(node, exported);
            }
            // `declare ...` in a .d.ts file wraps an ordinary declaration.
            "ambient_declaration" => {
                let mut cursor = node.walk();
                for inner in node.named_children(&mut cursor) {
                    self.script_declaration(inner, exported);
                }
                return;
            }
            _ => return,
        };
        let Some(name) = self.name_of(node) else {
            return;
        };
        let signature = self.signature(node, &["body"]);
        self.push(kind, name.to_string(), node, signature, exported);
        if kind == "class"
            && let Some(body) = node.child_by_field_name("body")
        {
            self.script_methods(body, name, exported);
        }
    }

    fn script_variables(&mut self, declaration: Node, exported: bool) {
        let keyword = declaration
            .child(0)
            .map_or("const", |token| self.text(token));
        let mut cursor = declaration.walk();
        for declarator in declaration.named_children(&mut cursor) {
            if declarator.kind() != "variable_declarator" {
                continue;
            }
            let Some(name) = declarator
                .child_by_field_name("name")
                .filter(|node| node.kind() == "identifier")
            else {
                continue;
            };
            let value = declarator.child_by_field_name("value");
            let function = value.filter(|node| {
                matches!(
                    node.kind(),
                    "arrow_function" | "function_expression" | "function"
                )
            });
            // A function-valued variable is a function for mapping purposes: keep its
            // parameters in the signature but not its body.
            let (kind, end) = match function {
                Some(function) => (
                    "fn",
                    function
                        .child_by_field_name("body")
                        .map_or(function.end_byte(), |body| body.start_byte()),
                ),
                None => (
                    "const",
                    value.map_or(declarator.end_byte(), |value| value.start_byte()),
                ),
            };
            let head = String::from_utf8_lossy(&self.source[declarator.start_byte()..end]);
            let signature = one_line(&format!("{keyword} {head}"));
            self.push(
                kind,
                self.text(name).to_string(),
                declarator,
                signature,
                exported,
            );
        }
    }

    fn script_methods(&mut self, body: Node, class: &str, exported: bool) {
        let mut cursor = body.walk();
        for member in body.named_children(&mut cursor) {
            if !matches!(
                member.kind(),
                "method_definition" | "method_signature" | "abstract_method_signature"
            ) {
                continue;
            }
            let Some(name) = member.child_by_field_name("name") else {
                continue;
            };
            let mut modifiers = member.walk();
            let private = name.kind() == "private_property_identifier"
                || member.children(&mut modifiers).any(|child| {
                    child.kind() == "accessibility_modifier" && self.text(child) != "public"
                });
            let signature = self.signature(member, &["body"]);
            self.push(
                "method",
                format!("{class}.{}", self.text(name)),
                member,
                signature,
                exported && !private,
            );
        }
    }

    // ---- C and C++ ----

    fn cpp(&mut self, parent: Node, scope: &str) {
        let mut cursor = parent.walk();
        for node in parent.named_children(&mut cursor) {
            match node.kind() {
                "function_definition" => self.cpp_function(node, scope, "fn", true),
                "declaration" if has_function_declarator(node) => {
                    self.cpp_function(node, scope, "fn", true)
                }
                "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier" => {
                    self.cpp_type(node, scope)
                }
                "type_definition" => {
                    let declarator = node.child_by_field_name("declarator");
                    if let Some(name) =
                        declarator.and_then(|declarator| self.declarator_name(declarator))
                    {
                        self.push(
                            "type",
                            format!("{scope}{name}"),
                            node,
                            format!("typedef {name}"),
                            true,
                        );
                    }
                }
                "alias_declaration" => {
                    if let Some(name) = self.name_of(node) {
                        let signature = self.signature(node, &[]);
                        self.push("type", format!("{scope}{name}"), node, signature, true);
                    }
                }
                // An anonymous namespace is file-private, so its contents are not mapped.
                "namespace_definition" => {
                    if let (Some(name), Some(body)) =
                        (self.name_of(node), node.child_by_field_name("body"))
                    {
                        self.cpp(body, &format!("{scope}{name}::"));
                    }
                }
                // Wrappers whose children are ordinary declarations. Include guards
                // put a header's entire content inside a preprocessor conditional.
                "template_declaration" | "linkage_specification" | "declaration_list" => {
                    self.cpp(node, scope)
                }
                kind if kind.starts_with("preproc_if") || kind.starts_with("preproc_el") => {
                    self.cpp(node, scope)
                }
                _ => {}
            }
        }
    }

    fn cpp_function(&mut self, node: Node, scope: &str, kind: &str, public: bool) {
        let declarator = node.child_by_field_name("declarator");
        let Some(name) = declarator.and_then(|declarator| self.declarator_name(declarator)) else {
            return;
        };
        let file_local = self.text(node).starts_with("static ");
        let signature = self.signature(node, &["body"]);
        self.push(
            kind,
            format!("{scope}{name}"),
            node,
            signature,
            public && !(kind == "fn" && file_local),
        );
    }

    fn cpp_type(&mut self, node: Node, scope: &str) {
        // Without a body this is a forward declaration or a use of the type.
        let (Some(name), Some(body)) = (self.name_of(node), node.child_by_field_name("body"))
        else {
            return;
        };
        let kind = match node.kind() {
            "class_specifier" => "class",
            "struct_specifier" => "struct",
            "union_specifier" => "union",
            _ => "enum",
        };
        let signature = self.signature(node, &["body"]);
        self.push(kind, format!("{scope}{name}"), node, signature, true);
        if matches!(kind, "class" | "struct") {
            self.cpp_members(body, &format!("{scope}{name}::"), kind == "struct");
        }
    }

    fn cpp_members(&mut self, body: Node, scope: &str, mut public: bool) {
        let mut cursor = body.walk();
        for member in body.named_children(&mut cursor) {
            match member.kind() {
                "access_specifier" => public = self.text(member).starts_with("public"),
                "function_definition" => self.cpp_function(member, scope, "method", public),
                "field_declaration" | "declaration" if has_function_declarator(member) => {
                    self.cpp_function(member, scope, "method", public)
                }
                _ => {}
            }
        }
    }

    /// The name at the centre of a (possibly pointer, reference or function) declarator.
    fn declarator_name(&self, mut node: Node) -> Option<&'a str> {
        loop {
            match node.kind() {
                "identifier"
                | "field_identifier"
                | "type_identifier"
                | "qualified_identifier"
                | "destructor_name"
                | "operator_name" => return Some(self.text(node)),
                _ => node = inner_declarator(node)?,
            }
        }
    }
}

/// Step one level into a C/C++ declarator. Most kinds name the inner declarator
/// with a field; reference declarators just nest it.
fn inner_declarator(node: Node) -> Option<Node> {
    node.child_by_field_name("declarator")
        .or_else(|| node.named_child(0))
}

/// Whether a C/C++ declaration declares a function (as opposed to a variable).
fn has_function_declarator(node: Node) -> bool {
    let mut current = node.child_by_field_name("declarator");
    while let Some(declarator) = current {
        if declarator.kind() == "function_declarator" {
            return true;
        }
        current = inner_declarator(declarator);
    }
    false
}

/// Collapse whitespace, drop the punctuation that introduced the body, and cap the length.
fn one_line(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = joined.trim_end_matches(['{', '=', ':', ';', ' ']);
    let trimmed = trimmed.strip_suffix("=>").unwrap_or(trimmed).trim_end();
    match trimmed.char_indices().nth(MAX_SIGNATURE_CHARS) {
        Some((cut, _)) => format!("{}…", &trimmed[..cut]),
        None => trimmed.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (kind, name, public) for every symbol, which is what the map is built from.
    fn outline(path: &str, source: &str) -> Vec<(String, String, bool)> {
        extract(path, source.as_bytes())
            .symbols
            .into_iter()
            .map(|s| (s.kind, s.name, s.public))
            .collect()
    }

    fn entry(kind: &str, name: &str, public: bool) -> (String, String, bool) {
        (kind.to_string(), name.to_string(), public)
    }

    fn signature_of(path: &str, source: &str, name: &str) -> String {
        let symbols = extract(path, source.as_bytes()).symbols;
        symbols
            .into_iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("no symbol {name}"))
            .signature
    }

    const RUST: &str = r#"
pub const LIMIT: usize = 64;
pub struct Item { pub id: u64 }
pub(crate) struct ItemId(pub u64);
enum Hidden { A }
pub trait Store { fn get(&self) -> Item; }
impl Item {
    pub fn new(id: u64) -> Self { Self { id } }
    fn secret(&self) {}
}
impl std::fmt::Display for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) }
}
pub fn load<T: Clone>(
    path: &str,
) -> Result<T, String>
where
    T: Default,
{
    todo!()
}
mod helpers;
pub mod nested { pub fn inner() {} }
mod hidden { pub fn unreachable() {} }
#[macro_export]
macro_rules! shout { () => {}; }
#[cfg(test)]
mod tests { fn ignored() {} }
"#;

    #[test]
    fn rust_outline() {
        assert_eq!(
            outline("lib.rs", RUST),
            vec![
                entry("const", "LIMIT", true),
                entry("struct", "Item", true),
                entry("struct", "ItemId", false),
                entry("enum", "Hidden", false),
                entry("trait", "Store", true),
                entry("method", "Item::new", true),
                entry("method", "Item::secret", false),
                entry("fn", "load", true),
                entry("fn", "nested::inner", true),
                entry("fn", "hidden::unreachable", false),
                entry("macro", "shout", true),
            ]
        );
    }

    #[test]
    fn rust_signatures_stop_at_the_body() {
        assert_eq!(
            signature_of("lib.rs", RUST, "LIMIT"),
            "pub const LIMIT: usize"
        );
        assert_eq!(signature_of("lib.rs", RUST, "Item"), "pub struct Item");
        assert_eq!(
            signature_of("lib.rs", RUST, "Item::new"),
            "pub fn new(id: u64) -> Self"
        );
        assert_eq!(
            signature_of("lib.rs", RUST, "load"),
            "pub fn load<T: Clone>( path: &str, ) -> Result<T, String> where T: Default,"
        );
    }

    const PYTHON: &str = r#"
import json

DEFAULT_URL = "http://localhost"
_CACHE = {}
version = "1"

@dataclass(frozen=True)
class Item:
    id: int

    @property
    def in_stock(self) -> bool:
        return True

class Client(Base):
    def __init__(self, url: str = DEFAULT_URL) -> None:
        self._url = url

    async def list_items(self) -> list[Item]:
        return []

    def _get(self, path: str):
        return None

def parse(payload: str) -> list[Item]:
    return []

def _helper():
    pass
"#;

    #[test]
    fn python_outline() {
        assert_eq!(
            outline("client.py", PYTHON),
            vec![
                entry("const", "DEFAULT_URL", true),
                entry("const", "_CACHE", false),
                entry("class", "Item", true),
                entry("method", "Item.in_stock", true),
                entry("class", "Client", true),
                entry("method", "Client.__init__", true),
                entry("method", "Client.list_items", true),
                entry("method", "Client._get", false),
                entry("fn", "parse", true),
                entry("fn", "_helper", false),
            ]
        );
    }

    #[test]
    fn python_signatures_stop_at_the_colon() {
        assert_eq!(
            signature_of("client.py", PYTHON, "Client"),
            "class Client(Base)"
        );
        assert_eq!(
            signature_of("client.py", PYTHON, "Client.list_items"),
            "async def list_items(self) -> list[Item]"
        );
        assert_eq!(
            signature_of("client.py", PYTHON, "DEFAULT_URL"),
            "DEFAULT_URL"
        );
    }

    const TYPESCRIPT: &str = r#"
import type { Item } from "./types";

export const DEFAULT_BASE_URL = "http://127.0.0.1:8080";
export type ItemId = number;
export interface Item { id: ItemId }
export enum Mode { Fast, Slow }
const internal = 1;

export class ApiClient extends Base {
  constructor(private readonly baseUrl: string) { super(); }
  async listItems(): Promise<Item[]> { return []; }
  private async get<T>(path: string): Promise<T> { throw new Error(path); }
  #secret(): void {}
}

export function formatItem(item: Item): string { return item.name; }
export const renderItems = async (client: ApiClient): Promise<string> => {
  return "";
};
function helper() {}
export default function main(): void {}
"#;

    #[test]
    fn typescript_outline() {
        assert_eq!(
            outline("client.ts", TYPESCRIPT),
            vec![
                entry("const", "DEFAULT_BASE_URL", true),
                entry("type", "ItemId", true),
                entry("interface", "Item", true),
                entry("enum", "Mode", true),
                entry("const", "internal", false),
                entry("class", "ApiClient", true),
                entry("method", "ApiClient.constructor", true),
                entry("method", "ApiClient.listItems", true),
                entry("method", "ApiClient.get", false),
                entry("method", "ApiClient.#secret", false),
                entry("fn", "formatItem", true),
                entry("fn", "renderItems", true),
                entry("fn", "helper", false),
                entry("fn", "main", true),
            ]
        );
    }

    #[test]
    fn typescript_signatures() {
        assert_eq!(
            signature_of("client.ts", TYPESCRIPT, "ApiClient"),
            "class ApiClient extends Base"
        );
        assert_eq!(
            signature_of("client.ts", TYPESCRIPT, "ApiClient.listItems"),
            "async listItems(): Promise<Item[]>"
        );
        assert_eq!(
            signature_of("client.ts", TYPESCRIPT, "ItemId"),
            "type ItemId = number"
        );
        assert_eq!(
            signature_of("client.ts", TYPESCRIPT, "DEFAULT_BASE_URL"),
            "const DEFAULT_BASE_URL"
        );
        assert_eq!(
            signature_of("client.ts", TYPESCRIPT, "renderItems"),
            "const renderItems = async (client: ApiClient): Promise<string>"
        );
    }

    #[test]
    fn javascript_and_tsx_are_parsed() {
        let js = "export function load() {}\nclass Local { run() {} }\n";
        assert_eq!(
            outline("load.mjs", js),
            vec![
                entry("fn", "load", true),
                entry("class", "Local", false),
                entry("method", "Local.run", false)
            ]
        );
        let tsx = "export function App(): JSX.Element { return <div>hi</div>; }\n";
        assert_eq!(outline("App.tsx", tsx), vec![entry("fn", "App", true)]);
    }

    const CPP_HEADER: &str = r#"
#ifndef STORE_H
#define STORE_H

namespace stock {

struct Item {
    int id;
    bool in_stock() const;
};

class Store {
public:
    explicit Store(int capacity);
    ~Store();
    Item* find(int id) const;
    int size() const { return size_; }
private:
    void compact();
    int size_;
};

enum class Mode { Fast, Slow };
using ItemList = std::vector<Item>;
template <typename T> T clamp(T value, T low, T high);
int count(const Store& store);

}  // namespace stock

extern "C" {
int stock_version(void);
}

#endif
"#;

    #[test]
    fn cpp_header_outline() {
        assert_eq!(
            outline("store.h", CPP_HEADER),
            vec![
                entry("struct", "stock::Item", true),
                entry("method", "stock::Item::in_stock", true),
                entry("class", "stock::Store", true),
                entry("method", "stock::Store::Store", true),
                entry("method", "stock::Store::~Store", true),
                entry("method", "stock::Store::find", true),
                entry("method", "stock::Store::size", true),
                entry("method", "stock::Store::compact", false),
                entry("enum", "stock::Mode", true),
                entry("type", "stock::ItemList", true),
                entry("fn", "stock::clamp", true),
                entry("fn", "stock::count", true),
                entry("fn", "stock_version", true),
            ]
        );
    }

    #[test]
    fn cpp_source_outline() {
        let source = r#"
#include "store.h"
namespace { int hidden() { return 0; } }
static int local_helper(int x) { return x; }
int stock::count(const Store& store) { return store.size(); }
Item* Store::find(int id) const { return nullptr; }
int main(int argc, char** argv) { return 0; }
int global_counter = 0;
"#;
        assert_eq!(
            outline("store.cpp", source),
            vec![
                entry("fn", "local_helper", false),
                entry("fn", "stock::count", true),
                entry("fn", "Store::find", true),
                entry("fn", "main", true),
            ]
        );
        assert_eq!(
            signature_of("store.cpp", source, "Store::find"),
            "Item* Store::find(int id) const"
        );
    }

    #[test]
    fn unsupported_and_broken_input_do_not_panic() {
        assert!(!supported("README.md"));
        assert!(!supported("bundle.min.js"));
        assert!(!supported("Makefile"));
        assert_eq!(extract("notes.txt", b"hello"), Parsed::default());
        // Garbage still parses to an error tree; whatever is recoverable is returned.
        let _ = extract("broken.rs", b"pub fn (((( \xff\xfe struct");
    }

    #[test]
    fn long_signatures_are_truncated_on_a_character_boundary() {
        let source = format!(
            "pub fn f(a: [&str; 1]) -> &'static str {{ \"{}\" }}\npub const S: &str = \"x\";",
            "é".repeat(10)
        );
        assert_eq!(
            signature_of("lib.rs", &source, "f"),
            "pub fn f(a: [&str; 1]) -> &'static str"
        );
        let long = format!("export type T = {};", vec!["\"é\""; 80].join(" | "));
        let signature = signature_of("t.ts", &long, "T");
        assert_eq!(signature.chars().count(), MAX_SIGNATURE_CHARS + 1);
        assert!(signature.ends_with('…'));
    }
}
