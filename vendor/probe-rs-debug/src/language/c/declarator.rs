//! C and C++ type spelling for both the GUI and the MCP snapshot.
use crate::{Modifier, VariableType};

impl VariableType {
    /// Render the declaration from the outside in. Qualifiers bind only to
    /// the current layer, including when the pointee has the same qualifier.
    pub fn c_type_name(&self) -> String {
        let mut ty = self;
        let mut declarator = String::new();
        let mut qualifiers = Vec::new();
        let base = loop {
            match ty {
                Self::Modified(Modifier::Typedef(alias), _) => break alias.as_str(),
                Self::Modified(modifier, inner) => {
                    match modifier {
                        Modifier::Const => qualifiers.push("const"),
                        Modifier::Volatile => qualifiers.push("volatile"),
                        Modifier::Restrict => qualifiers.push("restrict"),
                        Modifier::Atomic => qualifiers.push("_Atomic"),
                        Modifier::Reference => declarator.insert(0, '&'),
                        Modifier::RvalueReference => declarator.insert_str(0, "&&"),
                        Modifier::Typedef(_) => unreachable!(),
                    }
                    ty = inner;
                }
                Self::Pointer(pointee) => {
                    let q = take_qualifiers(&mut qualifiers);
                    let gap = if !q.is_empty() && declarator.starts_with('*') {
                        " "
                    } else {
                        ""
                    };
                    declarator = format!("*{q}{gap}{declarator}");
                    let Some(inner) = pointee else {
                        break "void";
                    };
                    ty = inner;
                }
                Self::Array {
                    item_type_name,
                    count,
                } => {
                    if declarator.starts_with(['*', '&']) {
                        declarator = format!("({declarator})");
                    }
                    declarator.push_str(&format!("[{count}]"));
                    ty = item_type_name;
                }
                Self::Bitfield(field, inner) => {
                    declarator.push_str(&format!(" {{{} bits}}", field.length));
                    ty = inner;
                }
                Self::Struct(name)
                | Self::Union(name)
                | Self::Base(name)
                | Self::Enum(name)
                | Self::Other(name) => {
                    break name.as_str();
                }
                Self::Namespace => break "namespace",
                Self::Unknown => break "<unknown>",
            }
        };
        let prefix = take_qualifiers(&mut qualifiers);
        let space = if prefix.is_empty() { "" } else { " " };
        let gap = if declarator.starts_with('(')
            || (declarator.starts_with('*') && declarator.chars().any(char::is_alphabetic))
        {
            " "
        } else {
            ""
        };
        format!("{prefix}{space}{base}{gap}{declarator}")
    }
}

fn take_qualifiers(qualifiers: &mut Vec<&str>) -> String {
    qualifiers.sort_unstable_by_key(|q| match *q {
        "const" => 0,
        "volatile" => 1,
        "restrict" => 2,
        _ => 3,
    });
    qualifiers.dedup();
    let text = qualifiers.join(" ");
    qualifiers.clear();
    text
}
