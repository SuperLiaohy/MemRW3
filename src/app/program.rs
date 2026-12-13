//! Owns the committed symbol source. The UI only edits a candidate path.
use crate::dwarf::{
    extract::load_elf_model,
    model::{DwarfModel, ResolvedTarget, SymbolPath},
};
use crate::model::VariablePool;
use crate::probe::ProbeWorkerHandle;
use crate::tr;

pub(super) enum ProgramLoad<'a> {
    Symbols,
    Trace(&'a mut VariablePool),
    Restore(&'a mut VariablePool),
}

#[derive(Default)]
pub(super) struct ProgramState {
    path: String,
    generation: u64,
}

impl ProgramState {
    pub(super) fn adopt(&mut self, path: String, generation: u64) {
        self.path = path;
        self.generation = generation;
    }
    pub(super) fn path(&self) -> &str {
        &self.path
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// Resolve the whole pool before publishing a new generation. Debug info
    /// is loaded asynchronously by the worker and reported separately.
    pub(super) fn load(
        &mut self,
        worker: &ProbeWorkerHandle,
        path: &str,
        mode: ProgramLoad<'_>,
    ) -> Result<DwarfModel, String> {
        let (pool, restore) = match mode {
            ProgramLoad::Symbols => (None, false),
            ProgramLoad::Trace(pool) => (Some(pool), false),
            ProgramLoad::Restore(pool) => (Some(pool), true),
        };
        let path = path.trim();
        let model = if restore
            && path.is_empty()
            && pool.as_ref().is_some_and(|p| p.iter().next().is_none())
        {
            DwarfModel::default()
        } else {
            load_elf_model(path)?
        };
        let updates = pool
            .as_deref()
            .map(|pool| resolve_pool(&model, pool))
            .transpose()?;
        let generation = self.generation.wrapping_add(1).max(1);
        worker.set_program(
            (!path.is_empty()).then(|| path.into()),
            generation,
            restore,
            updates.is_some(),
        )?;

        if let (Some(pool), Some(updates)) = (pool, updates) {
            for (variable, target) in pool.iter_mut().zip(updates) {
                variable.retire_deliveries();
                variable.unresolved = false;
                variable.size = target.size;
                variable.address = target.address;
                variable.ext_type = target.scalar_type;
            }
        }
        self.path = path.to_owned();
        self.generation = generation;
        Ok(model)
    }
}

fn resolve_pool(model: &DwarfModel, pool: &VariablePool) -> Result<Vec<ResolvedTarget>, String> {
    let mut updates = Vec::new();
    let mut errors = Vec::new();
    for variable in pool.iter() {
        let name = &variable.name;
        let path = match SymbolPath::parse(name) {
            Ok(path) => path,
            Err(_) => {
                errors.push(tr!(
                    "\"{}\": 符号路径格式无效",
                    "\"{}\": invalid symbol path syntax",
                    name
                ));
                continue;
            }
        };
        let matches = model.trace_exact(&path);
        match matches.as_slice() {
            [target] => {
                if !target.scalar_type.is_readable() || target.size == 0 || target.size > 8 {
                    errors.push(tr!(
                        "\"{}\": 匹配节点不是可读取的标量类型（大小 {} 字节）",
                        "\"{}\": matched node is not a readable scalar type ({} bytes)",
                        name,
                        target.size
                    ));
                    continue;
                }
                updates.push(target.clone());
            }
            [] => errors.push(tr!("\"{}\": 未找到匹配", "\"{}\": no match found", name)),
            many => errors.push(tr!(
                "\"{}\": 匹配到多个 ({}) 节点",
                "\"{}\": matched multiple nodes ({})",
                name,
                many.len()
            )),
        }
    }
    if errors.is_empty() {
        Ok(updates)
    } else {
        Err(tr!(
            "追踪失败，未更新任何变量。\n{}",
            "Tracing failed. No variables updated.\n{}",
            errors.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dwarf::model::{
        CompositeKind, DwarfNode, ModelCuInfo, NodeId, NodeKind, NodeLocation,
    };
    use crate::model::{ScalarType, VariableSpec};

    #[test]
    fn failed_load_keeps_committed_path_and_generation() {
        let worker = ProbeWorkerHandle::spawn(Default::default(), Box::new(|| {}));
        let mut program = ProgramState {
            path: "previous.elf".into(),
            generation: 7,
        };
        assert!(program.load(&worker, "", ProgramLoad::Symbols).is_err());
        assert_eq!(program.path(), "previous.elf");
        assert_eq!(program.generation(), 7);
    }

    #[test]
    fn only_config_restore_can_clear_the_current_image() {
        let worker = ProbeWorkerHandle::spawn(Default::default(), Box::new(|| {}));
        let mut program = ProgramState {
            path: "previous.elf".into(),
            generation: 2,
        };
        let mut pool = VariablePool::default();
        assert!(
            program
                .load(&worker, "", ProgramLoad::Trace(&mut pool))
                .is_err()
        );
        assert_eq!(program.generation(), 2);
        program
            .load(&worker, "", ProgramLoad::Restore(&mut pool))
            .unwrap();
        assert_eq!(program.generation(), 3);
        assert!(program.path().is_empty());
    }

    #[test]
    fn partial_trace_does_not_publish_even_the_valid_addresses() {
        let model = DwarfModel::new(
            vec![ModelCuInfo {
                cu_name: "main.c".into(),
                variables: vec![NodeId(0)],
            }],
            vec![DwarfNode {
                parent: None,
                name: "counter".into(),
                type_name: "uint32_t".into(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U32,
                },
                location: NodeLocation::Absolute(0x2000_0040),
                size: 4,
                children: Vec::new(),
            }],
        );
        let mut pool = VariablePool::default();
        let spec = VariableSpec {
            name: "counter".into(),
            address: 0x2000_0000,
            size: 4,
            scalar_type: ScalarType::U32,
        };
        let id = pool.add(&spec);
        assert_eq!(resolve_pool(&model, &pool).unwrap()[0].address, 0x2000_0040);
        pool.add(&VariableSpec {
            name: "missing".into(),
            ..spec
        });
        assert!(resolve_pool(&model, &pool).unwrap_err().contains("missing"));
        assert_eq!(pool.get(id).unwrap().address, 0x2000_0000);
    }

    #[test]
    fn trace_pool_rejects_non_readable_types_without_corrupting_pool() {
        let nodes = vec![DwarfNode {
            parent: None,
            name: "state".to_owned(),
            type_name: "State".to_owned(),
            kind: NodeKind::Composite {
                kind: CompositeKind::Struct,
            },
            location: NodeLocation::Absolute(0x2000_0100),
            size: 16,
            children: Vec::new(),
        }];
        let model = DwarfModel::new(
            vec![ModelCuInfo {
                cu_name: "test.c".to_owned(),
                variables: vec![NodeId(0)],
            }],
            nodes,
        );
        let mut pool = VariablePool::default();
        let var_id = pool.add(&VariableSpec {
            name: "state".to_owned(),
            address: 0x2000_0000,
            scalar_type: ScalarType::U32,
            size: 4,
        });

        assert!(resolve_pool(&model, &pool).is_err());
        let var = pool.get(var_id).unwrap();
        // Original variable entry remained intact.
        assert_eq!(var.address, 0x2000_0000);
        assert_eq!(var.ext_type, ScalarType::U32);
        assert_eq!(var.size, 4);
    }
}
