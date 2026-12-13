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
    let limit = uint(args, "limit", 5, 100)? as usize;
    let frame = uint(args, "frame", s.selected_frame as u64, u32::MAX as u64)? as usize;
    let sections = args["sections"].as_array().ok_or("invalid_argument")?;
    if sections.is_empty() || sections.len() > 5 || limit == 0 {
        return Err("invalid_argument");
    }
    let mut out =
        json!({"stop_ref":args["stop_ref"],"generation":s.program_generation.to_string()});
    let mut more = false;
    let bounded = |v: &str| v.chars().take(256).collect::<String>();
    for key in sections {
        let key = key.as_str().ok_or("invalid_argument")?;
        if out.get(key).is_some() {
            return Err("invalid_argument");
        }
        macro_rules! page {
            ($src:expr,$map:expr) => {{
                more |= $src.len() > start + limit;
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
                s.instructions,
                |i| json!({"address":format!("{:#x}",i.address),"instruction":bounded(&i.instruction)})
            ),
            "variables" if frame == s.selected_frame => page!(
                s.variables,
                |v| json!({"name":bounded(&v.name),"type":bounded(&v.type_name),
                    "availability":v.availability,
                    "value":(v.availability == crate::model::VariableAvailability::Available).then(|| bounded(&v.value)),
                    "reference":v.reference,"parent_reference":v.parent_reference,"has_children":v.has_children})
            ),
            "variables" => return Err("frame_not_captured"),
            _ => return Err("invalid_section"),
        }
    }
    out["next_cursor"] = json!(more.then_some(start + limit));
    Ok(out)
}
