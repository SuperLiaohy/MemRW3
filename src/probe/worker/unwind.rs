//! Keep probe-rs diagnostics out of selectable frames and step-depth counts.
use super::inspect_memory::Inspection;
use super::source_step::register_value_u64;
use super::*;
use std::ops::Range;

#[derive(Default)]
pub(super) struct StackTrace {
    pub frames: Vec<StackFrame>,
    pub warning: Option<String>,
}

pub(super) fn capture(
    core: &mut probe_rs::Core<'_>,
    registers: DebugRegisters,
    debug_info: &DebugInfo,
    code: Option<&ProgramCode>,
    ram: Option<&[Range<u64>]>,
    isa: Option<InstructionSet>,
    limit: usize,
) -> Result<StackTrace, String> {
    let handler = exception_handler_for_core(core.core_type());
    let frames = debug_info
        .unwind(
            &mut Inspection { core, ram },
            registers,
            handler.as_ref(),
            isa,
            limit,
        )
        .map_err(|error| error.to_string())?;
    Ok(normalize(frames, limit, |pc| {
        code.is_some_and(|code| code.contains_address(pc, isa))
    }))
}

fn normalize(
    mut frames: Vec<StackFrame>,
    limit: usize,
    in_image: impl Fn(u64) -> bool,
) -> StackTrace {
    // probe-rs-debug 0.31 can return Ok with an error appended to the first
    // or last function, or a synthetic final frame for an exception error.
    // A failure to find the caller does not invalidate the current function.
    let mut warning = take_diagnostic(&mut frames);
    // Never discard the current PC, or an otherwise valid unsymbolized
    // caller solely because its name is unknown.
    if warning.is_some()
        && frames.len() > 1
        && frames.last().is_some_and(|frame| {
            frame.function_name.starts_with("<unknown function @ ")
                && frame.source_location.is_none()
                && frame.local_variables.is_none()
                && !frame.is_inlined
                && !register_value_u64(frame.pc).is_some_and(&in_image)
        })
    {
        frames.pop();
    }
    if frames.len() >= limit {
        frames.truncate(limit);
        warning.get_or_insert_with(|| format!("已达到 {limit} 帧展开上限"));
    }
    StackTrace { frames, warning }
}

fn take_diagnostic(frames: &mut Vec<StackFrame>) -> Option<String> {
    let last = &mut frames.last_mut()?.function_name;
    if last.starts_with("UNWIND: Error while checking for exception context.") {
        return frames.pop().map(|frame| frame.function_name);
    }
    if let Some((function, error)) = last.split_once(" : ERROR: ") {
        let error = error.to_owned();
        last.truncate(function.len());
        return Some(error);
    }
    let first = &mut frames.first_mut()?.function_name;
    let (function, error) = first.split_once(" : ERROR : ")?;
    let error = error.to_owned();
    first.truncate(function.len());
    Some(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(pc: u32, name: &str) -> StackFrame {
        StackFrame {
            id: ObjectRef::from(1i64),
            function_name: name.into(),
            pc: RegisterValue::U32(pc),
            registers: DebugRegisters(Vec::new()),
            source_location: None,
            frame_base: None,
            canonical_frame_address: None,
            is_inlined: false,
            local_variables: None,
        }
    }

    #[test]
    fn h723_stack_boundary_does_not_create_a_phantom_caller() {
        let stack = normalize(
            vec![
                frame(0x08000f76, "main"),
                frame(
                    0xee,
                    "<unknown function @ 0x000000ee> : ERROR: UNWIND: Failed to read value for register R4 from address 0x0000000020020000 (4 bytes): Outside authorized RAM",
                ),
            ],
            64,
            |pc| (0x08000000..0x08020000).contains(&pc),
        );
        assert_eq!(stack.frames.len(), 1);
        assert_eq!(stack.frames[0].function_name, "main");
        assert!(stack.warning.unwrap().contains("Outside authorized RAM"));
    }

    #[test]
    fn preserves_named_and_executable_frames_when_their_caller_is_unavailable() {
        for name in ["main", "<unknown function @ 0x08000020>"] {
            let stack = normalize(
                vec![
                    frame(0x08000010, "inner"),
                    frame(
                        0x08000020,
                        &format!("{name} : ERROR: UNWIND: missing register"),
                    ),
                ],
                64,
                |_| true,
            );
            assert_eq!(stack.frames[1].function_name, name);
            assert_eq!(stack.warning.as_deref(), Some("UNWIND: missing register"));
        }
        let stack = normalize(
            vec![frame(2, "<unknown function @ 0x2> : ERROR : no debug info")],
            64,
            |_| false,
        );
        assert_eq!(stack.frames[0].function_name, "<unknown function @ 0x2>");
        assert_eq!(stack.warning.as_deref(), Some("no debug info"));
    }

    #[test]
    fn distinguishes_exception_diagnostics_from_handlers_and_unsymbolized_code() {
        let stack = normalize(
            vec![
                frame(16, "handler"),
                frame(
                    16,
                    "UNWIND: Error while checking for exception context. No caller",
                ),
            ],
            64,
            |_| true,
        );
        assert_eq!(stack.frames.len(), 1);
        assert!(stack.warning.is_some());
        let stack = normalize(
            vec![frame(16, "handler"), frame(32, "<unknown function @ 0x20>")],
            64,
            |_| false,
        );
        assert_eq!(stack.frames.len(), 2);
        assert!(stack.warning.is_none());
        let limited = normalize(stack.frames, 1, |_| true);
        assert_eq!(limited.frames.len(), 1);
        assert!(limited.warning.is_some());
    }
}
