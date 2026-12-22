use std::fmt::Write;

use crate::RapEntry;
use crate::RapFile;
use crate::RapValue;

/// Format a parsed rapified config as human-readable class definitions.
pub fn decompile(rap: &RapFile) -> String {
    let mut out = String::new();
    write_class_entries(&mut out, &rap.root.entries, 0);
    out
}

fn write_class_entries(out: &mut String, entries: &[RapEntry], indent: usize) {
    let prefix: String = "\t".repeat(indent);
    for entry in entries {
        match entry {
            RapEntry::Class { name, body } => {
                if body.parent.is_empty() {
                    let _ = writeln!(out, "{prefix}class {name}");
                } else {
                    let _ = writeln!(out, "{prefix}class {name} : {}", body.parent);
                }
                let _ = writeln!(out, "{prefix}{{");
                write_class_entries(out, &body.entries, indent + 1);
                let _ = writeln!(out, "{prefix}}};");
            }
            RapEntry::Property { name, value } => {
                let _ = writeln!(out, "{prefix}{name} = {};", format_value(value));
            }
            RapEntry::Array { name, elements, append } => {
                let op = if *append { "+=" } else { "=" };
                let vals: Vec<String> = elements.iter().map(format_value).collect();
                let _ = writeln!(out, "{prefix}{name}[] {op} {{{}}};", vals.join(", "));
            }
            RapEntry::ExternClass(name) => {
                let _ = writeln!(out, "{prefix}class {name};");
            }
            RapEntry::Delete(name) => {
                let _ = writeln!(out, "{prefix}delete {name};");
            }
        }
    }
}

fn format_value(v: &RapValue) -> String {
    match v {
        RapValue::String(s) => format!("\"{s}\""),
        RapValue::Float(f) => format!("{f}"),
        RapValue::Int(i) => format!("{i}"),
        RapValue::Int64(i) => format!("{i}"),
        RapValue::Array(elements) => {
            let vals: Vec<String> = elements.iter().map(format_value).collect();
            format!("{{{}}}", vals.join(", "))
        }
    }
}
