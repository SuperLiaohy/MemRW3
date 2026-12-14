use super::*;

pub(super) fn page(s: &DebugSnapshot, args: &Value) -> Result<Value> {
    keys(
        args,
        &[
            "session_id",
            "stop_ref",
            "sections",
            "frame",
            "cursor",
            "limit",
        ],
    )?;
    let start = uint(args, "cursor", 0, u32::MAX as u64)? as usize;
    const DEFAULT_PAGE: usize = 5;
    let limit = uint(args, "limit", DEFAULT_PAGE as u64, 100)? as usize;
    let frame = uint(args, "frame", s.selected_frame as u64, u32::MAX as u64)? as usize;
    let sections = args["sections"].as_array().ok_or("invalid_argument")?;
    if sections.is_empty() || sections.len() > 5 || limit == 0 {
        return Err("invalid_argument");
    }
    let mut out =
        json!({"stop_ref":args["stop_ref"],"generation":s.program_generation.to_string()});
    // Keep cursor coordinates stable if the client changes page size. Show the
    // current instruction on the default first page even deep inside a function.
    let preceding =
        s.pc.and_then(|pc| s.instructions.iter().position(|i| i.address == pc))
            .unwrap_or_default()
            .saturating_sub(DEFAULT_PAGE - 1);
    let instructions = &s.instructions[preceding..];
    let next = start.saturating_add(limit);
    let mut more = false;
    let bounded = |v: &str| v.chars().take(256).collect::<String>();
    for key in sections {
        let key = key.as_str().ok_or("invalid_argument")?;
        if out.get(key).is_some() {
            return Err("invalid_argument");
        }
        macro_rules! page {
            ($src:expr,$map:expr) => {{
                more |= $src.len() > next;
                Value::Array($src.iter().skip(start).take(limit).map($map).collect())
            }};
        }
        out[key] = match key {
            "pc" => json!(s.pc.map(|pc| format!("{pc:#x}"))),
            "frames" => {
                out["unwind_incomplete"] = json!(s.unwind_incomplete);
                page!(
                    s.frames,
                    |f| json!({"index":f.index,"function":bounded(&f.function),"pc":format!("{:#x}",f.pc),"file":f.source.as_ref().and_then(|l|l.path.rsplit(['/','\\']).next()),"line":f.source.as_ref().and_then(|l|l.line)})
                )
            }
            "registers" => page!(s.registers, |r| json!({"name":r.name,"value":r.value})),
            "instructions" => page!(
                instructions,
                |i| json!({"address":format!("{:#x}",i.address),"instruction":bounded(&i.instruction)})
            ),
            "variables" if frame == s.selected_frame => {
                // MCP exposes an immutable snapshot. Only advertise descendants
                // available in this snapshot, including those on later pages.
                let parents: std::collections::HashSet<_> =
                    s.variables.iter().map(|v| v.parent_reference).collect();
                page!(s.variables, |v| json!({
                    "name": bounded(&v.name),
                    "type": bounded(&v.type_name),
                    "availability": v.availability,
                    "value": (v.availability == crate::model::VariableAvailability::Available)
                        .then(|| bounded(&v.value)),
                    "reference": v.reference,
                    "parent_reference": v.parent_reference,
                    "has_children": parents.contains(&v.reference)
                }))
            }
            "variables" => return Err("frame_not_captured"),
            _ => return Err("invalid_section"),
        }
    }
    out["next_cursor"] = json!(more.then_some(next));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{InstructionView, VariableAvailability, VariableView};

    #[test]
    fn pages_keep_a_stable_pc_window_and_only_advertise_captured_children() {
        let variable = |reference, parent_reference| VariableView {
            reference,
            parent_reference,
            name: "node".into(),
            type_name: "T".into(),
            availability: VariableAvailability::Available,
            value: "T".into(),
            editable_value: None,
            has_children: true,
            writable: false,
        };
        let snapshot = DebugSnapshot {
            pc: Some(0x1040),
            instructions: (0..40)
                .map(|n| InstructionView {
                    address: 0x1000 + 2 * n,
                    instruction: "nop".into(),
                    bytes: "00 bf".into(),
                    source: None,
                })
                .collect(),
            variables: vec![variable(7, 0), variable(8, 7)],
            ..Default::default()
        };
        let mut args = json!({"sections":["instructions", "variables"]});
        let first = page(&snapshot, &args).unwrap();
        assert_eq!(first["instructions"][4]["address"], "0x1040");
        assert_eq!(first["variables"][1]["has_children"], false);
        args["limit"] = json!(1);
        let small = page(&snapshot, &args).unwrap();
        assert_eq!(small["variables"][0]["has_children"], true);
        args["cursor"] = first["next_cursor"].clone();
        assert_eq!(
            page(&snapshot, &args).unwrap()["instructions"][0]["address"],
            "0x1042"
        );
    }
}
