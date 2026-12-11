use std::collections::HashMap;

use eframe::egui::{self, Ui};

use crate::dwarf;
use crate::dwarf::model::{DwarfModel, NodeId, NodeKind, NodeLocation, SymbolPath};
use crate::model::{ScalarType, VariablePool};
use crate::tr;
use crate::ui::composite_add_dialog::{
    CompositeAddDialog, CompositeAddOutcome, MAX_COMPOSITE_ADD_LEAVES,
};
use crate::ui::plugin::{MemRWPlugin, PluginAction, ToastLevel, VariableCandidate};
use crate::ui::theme;
use crate::ui::variable_tree_state::{NodeEditConfig, VariableTreeState};
use crate::ui::widgets::{
    TOOLBAR_BUTTON_HEIGHT, apply_window_always_on_top, pin_window_button, toolbar_divider,
    window_level_for,
};

// Keep the sheet above normal panels while reserving Foreground for Toasts and popups.
const VARIABLE_TREE_LAYER_ORDER: egui::Order = egui::Order::Middle;
const BOTTOM_SHEET_HANDLE_HEIGHT: f32 = 20.0;

#[derive(Debug, Clone)]
struct VariableTreeTarget {
    plugin_id: String,
    viewport_id: egui::ViewportId,
    popped: bool,
}

pub struct VariableTreePanel {
    pub tree: VariableTreeState,
    pub elf_path: String,
    target: Option<VariableTreeTarget>,
    drag_state: Option<(f32, f32)>,
    height: Option<f32>,
    edit_configs: HashMap<NodeId, NodeEditConfig>,
    composite_dialog: Option<CompositeAddDialog>,
    loaded_elf_path: Option<String>,
    program_generation: u64,
    popout_always_on_top: bool,
}

impl VariableTreePanel {
    pub fn new(model: DwarfModel) -> Self {
        Self {
            tree: VariableTreeState::new(model),
            elf_path: String::new(),
            target: None,
            drag_state: None,
            height: None,
            edit_configs: HashMap::new(),
            composite_dialog: None,
            loaded_elf_path: None,
            program_generation: 0,
            popout_always_on_top: false,
        }
    }

    pub fn open(&mut self, plugin_id: impl Into<String>, viewport_id: egui::ViewportId) {
        let popped = self.target.as_ref().is_some_and(|target| target.popped);
        self.target = Some(VariableTreeTarget {
            plugin_id: plugin_id.into(),
            viewport_id,
            popped,
        });
        if !popped {
            self.drag_state = None;
        }
    }

    /// Returns true if a docked bottom sheet is actively visible in `viewport_id`.
    /// When `active_plugin_id` is provided (e.g. root viewport), also verifies the owning plugin
    /// is currently visible so switching tabs or popping out can never soft-lock the window.
    pub fn is_open_in(
        &self,
        viewport_id: egui::ViewportId,
        active_plugin_id: Option<&str>,
    ) -> bool {
        self.target.as_ref().is_some_and(|target| {
            !target.popped
                && target.viewport_id == viewport_id
                && active_plugin_id.is_none_or(|active| active == target.plugin_id)
        })
    }

    pub fn close_in(&mut self, viewport_id: egui::ViewportId) {
        if self
            .target
            .as_ref()
            .is_some_and(|target| !target.popped && target.viewport_id == viewport_id)
        {
            self.target = None;
            self.drag_state = None;
            self.composite_dialog = None;
        }
    }

    pub fn close_if_not_plugin(&mut self, viewport_id: egui::ViewportId, plugin_id: &str) {
        if self.target.as_ref().is_some_and(|target| {
            !target.popped && target.viewport_id == viewport_id && target.plugin_id != plugin_id
        }) {
            self.target = None;
            self.drag_state = None;
            self.composite_dialog = None;
        }
    }

    pub fn show(
        &mut self,
        host_ui: &mut Ui,
        plugin: &mut dyn MemRWPlugin,
        pool: &mut VariablePool,
        actions: &mut Vec<PluginAction>,
    ) {
        let viewport_id = host_ui.ctx().viewport_id();
        let Some(target) = self.target.as_ref() else {
            return;
        };
        if target.popped || target.viewport_id != viewport_id || target.plugin_id != plugin.id() {
            return;
        }

        if self.composite_dialog.is_none()
            && host_ui
                .ctx()
                .input(|input| input.key_pressed(egui::Key::Escape))
        {
            self.target = None;
            self.drag_state = None;
            return;
        }

        let viewport_rect = host_ui.ctx().viewport_rect();
        let window_width = viewport_rect.width();
        let window_height = viewport_rect.height();
        let clamped_height = self
            .height
            .unwrap_or(window_height * 0.56)
            .clamp(window_height * 0.30, window_height * 0.85);
        self.height = Some(clamped_height);
        let sheet_top = (viewport_rect.bottom() - clamped_height).max(viewport_rect.top());
        let colors = theme::palette(host_ui);
        let overlay_id = egui::Id::new(("variable_tree_overlay", viewport_id));
        let sheet_id = egui::Id::new(("variable_tree_sheet", viewport_id));

        egui::Area::new(overlay_id)
            .fixed_pos(viewport_rect.min)
            .order(VARIABLE_TREE_LAYER_ORDER)
            .show(host_ui.ctx(), |ui| {
                ui.painter()
                    .rect_filled(viewport_rect, 0.0, colors.modal_overlay);
                if ui
                    .interact(viewport_rect, ui.next_auto_id(), egui::Sense::click())
                    .clicked()
                {
                    self.target = None;
                }
            });

        egui::Area::new(sheet_id)
            .fixed_pos(egui::pos2(viewport_rect.left(), sheet_top))
            .order(VARIABLE_TREE_LAYER_ORDER)
            .constrain(true)
            .show(host_ui.ctx(), |ui| {
                ui.set_min_size(egui::vec2(window_width, clamped_height));
                ui.set_max_size(egui::vec2(window_width, clamped_height));
                egui::Frame::NONE
                    .fill(colors.elevated_bg)
                    .stroke(theme::panel_stroke(ui))
                    .corner_radius(egui::CornerRadius {
                        nw: 12,
                        ne: 12,
                        sw: 0,
                        se: 0,
                    })
                    .show(ui, |ui| {
                        ui.set_min_size(egui::vec2(window_width, clamped_height));
                        ui.set_max_size(egui::vec2(window_width, clamped_height));
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let target_height =
                            bottom_sheet_handle(ui, &mut self.drag_state, clamped_height);
                        self.height =
                            Some(target_height.clamp(window_height * 0.30, window_height * 0.85));
                        egui::Frame::NONE
                            .inner_margin(egui::Margin {
                                left: 12,
                                right: 12,
                                top: 6,
                                bottom: 8,
                            })
                            .show(ui, |ui| {
                                self.show_contents(ui, plugin, pool, actions);
                            });
                    });
            });
    }

    pub fn show_popout(
        &mut self,
        host_ui: &mut Ui,
        plugins: &mut [Box<dyn MemRWPlugin>],
        pool: &mut VariablePool,
        actions: &mut Vec<PluginAction>,
    ) -> Option<String> {
        let target = self.target.clone().filter(|target| target.popped)?;
        let Some(plugin) = plugins
            .iter_mut()
            .find(|plugin| plugin.id() == target.plugin_id)
        else {
            self.target = None;
            return None;
        };
        let viewport_id = egui::ViewportId::from_hash_of("variable_tree_popout");
        let host_viewport_id = host_ui.ctx().viewport_id();
        let title = variable_tree_window_title(plugin.native_window_title());
        let mut close_requested = false;
        host_ui.ctx().show_viewport_immediate(
            viewport_id,
            egui::ViewportBuilder::default()
                .with_title(title)
                .with_inner_size([1000.0, 620.0])
                .with_min_inner_size([700.0, 450.0])
                .with_resizable(true)
                .with_window_level(window_level_for(self.popout_always_on_top)),
            |viewport_ui, _class| {
                if viewport_ui
                    .ctx()
                    .input(|input| input.viewport().close_requested())
                {
                    close_requested = true;
                    return;
                }
                egui::CentralPanel::default().show_inside(viewport_ui, |ui| {
                    self.show_contents(ui, plugin.as_mut(), pool, actions);
                });
            },
        );
        if close_requested {
            self.target = None;
            self.drag_state = None;
            self.popout_always_on_top = false;
            return None;
        }

        let popped_in = self
            .target
            .as_ref()
            .is_some_and(|current| current.plugin_id == target.plugin_id && !current.popped);
        if popped_in {
            self.popout_always_on_top = false;
            if let Some(current) = self.target.as_mut() {
                current.viewport_id = host_viewport_id;
            }
            Some(target.plugin_id)
        } else {
            None
        }
    }

    fn show_contents(
        &mut self,
        ui: &mut Ui,
        plugin: &mut dyn MemRWPlugin,
        pool: &mut VariablePool,
        actions: &mut Vec<PluginAction>,
    ) {
        let is_popped = self.target.as_ref().is_some_and(|target| target.popped);
        let mut close_requested = false;
        let mut pop_requested = None;

        // Compact single top bar combining ELF path/actions + Pop out/in + Close
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(egui::RichText::new(tr!("ELF:", "ELF:")).strong().size(12.0));
            let controls_w = if is_popped { 308.0 } else { 278.0 };
            ui.add_sized(
                [
                    (ui.available_width() - controls_w).max(120.0),
                    TOOLBAR_BUTTON_HEIGHT,
                ],
                egui::TextEdit::singleline(&mut self.elf_path).hint_text(tr!(
                    "选择或输入 firmware.elf 路径…",
                    "Pick or enter a firmware.elf path…"
                )),
            );
            if ui
                .add(
                    egui::Button::new(egui::RichText::new(tr!("浏览", "Browse")).size(11.5))
                        .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
                )
                .on_hover_text(tr!(
                    "选择 ELF/AXF 文件并自动解析符号树",
                    "Pick an ELF/AXF file and load symbols automatically"
                ))
                .clicked()
                && let Some(path) = crate::ui::file_dialog()
                    .add_filter("ELF/AXF", &["elf", "axf", "out"])
                    .add_filter(tr!("全部", "All"), &["*"])
                    .pick_file()
            {
                self.elf_path = path.display().to_string();
                match self.load_elf() {
                    Ok(()) => actions.push(PluginAction::Toast {
                        level: ToastLevel::Success,
                        message: tr!("ELF 符号已加载", "ELF symbols loaded").to_owned(),
                    }),
                    Err(message) => actions.push(PluginAction::Toast {
                        level: ToastLevel::Error,
                        message,
                    }),
                }
            }
            if ui
                .add(
                    egui::Button::new(egui::RichText::new(tr!("加载", "Load")).size(11.5))
                        .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
                )
                .clicked()
            {
                match self.load_elf() {
                    Ok(()) => actions.push(PluginAction::Toast {
                        level: ToastLevel::Success,
                        message: tr!("ELF 符号已加载", "ELF symbols loaded").to_owned(),
                    }),
                    Err(message) => actions.push(PluginAction::Toast {
                        level: ToastLevel::Error,
                        message,
                    }),
                }
            }
            if ui
                .add(
                    egui::Button::new(egui::RichText::new(tr!("追踪", "Trace")).size(11.5))
                        .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
                )
                .on_hover_text(tr!(
                    "重新加载 ELF 并更新已有监控变量的最新符号地址",
                    "Reload ELF and re-resolve addresses for monitored variables"
                ))
                .clicked()
            {
                self.trace_variables(pool, actions);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if is_popped && pin_window_button(ui, self.popout_always_on_top).clicked() {
                    self.popout_always_on_top = !self.popout_always_on_top;
                    apply_window_always_on_top(ui.ctx(), self.popout_always_on_top);
                }
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new(tr!("× 关闭", "× Close")).size(11.5))
                            .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
                    )
                    .clicked()
                {
                    close_requested = true;
                }
                let pop_label = if is_popped {
                    tr!("↙ 嵌入", "↙ Pop in")
                } else {
                    tr!("↗ 弹出", "↗ Pop out")
                };
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new(pop_label).size(11.5))
                            .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
                    )
                    .clicked()
                {
                    pop_requested = Some(!is_popped);
                }
                toolbar_divider(ui);
            });
        });
        if close_requested {
            self.target = None;
            self.composite_dialog = None;
            self.popout_always_on_top = false;
        } else if let Some(popped) = pop_requested
            && let Some(target) = self.target.as_mut()
        {
            target.popped = popped;
            if !popped {
                self.popout_always_on_top = false;
            }
            self.drag_state = None;
        }
        ui.add_space(3.0);
        ui.separator();
        ui.add_space(3.0);

        let remaining_height = ui.available_height().max(0.0);
        let total_width = ui.available_width().max(0.0);
        let right_width = (total_width * 0.34).clamp(240.0, 380.0);
        let left_width = (total_width - right_width - 10.0).max(200.0);
        let mut activated_node = None;
        ui.horizontal(|ui| {
            // Left pane: NO outer ScrollArea; vari_tree_ui pins the search bar and owns the single ScrollArea.
            let (left_rect, _) = ui.allocate_exact_size(
                egui::vec2(left_width, remaining_height),
                egui::Sense::hover(),
            );
            let mut left_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(left_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            left_ui.set_clip_rect(left_rect);
            activated_node = crate::ui::vari_tree_ui(&mut left_ui, &mut self.tree);

            ui.separator();

            // Right pane: NO outer ScrollArea; vari_properties_ui pins its title and owns the single ScrollArea.
            let (right_rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width().max(1.0), remaining_height),
                egui::Sense::hover(),
            );
            let mut right_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(right_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            right_ui.set_clip_rect(right_rect);
            self.show_selected_properties(&mut right_ui, plugin, pool, actions);
        });

        // Handle double-click quick-add on readable scalar leaf nodes
        if let Some(node_id) = activated_node {
            self.try_quick_add_node(node_id, plugin, pool, actions);
        }

        self.show_composite_dialog(ui.ctx(), plugin, pool, actions);
    }

    fn try_quick_add_node(
        &mut self,
        node_id: NodeId,
        plugin: &mut dyn MemRWPlugin,
        pool: &mut VariablePool,
        actions: &mut Vec<PluginAction>,
    ) {
        let Some(node) = self.tree.model.node(node_id) else {
            return;
        };
        if !node.children.is_empty() {
            return;
        }
        let model = &self.tree.model;
        let selected_array_indices = &mut self.tree.selected_array_indices;
        let config = self.edit_configs.entry(node_id).or_insert_with(|| {
            NodeEditConfig::from_node(model, node_id, selected_array_indices)
                .expect("valid activated NodeId")
        });
        config.sync_from_model(model, node_id, selected_array_indices, false);
        if !config.address_valid || !config.ext_type.is_readable() {
            return;
        }
        let candidate = match variable_candidate(model, node_id, config) {
            Ok(c) => c,
            Err(message) => {
                actions.push(PluginAction::Toast {
                    level: ToastLevel::Error,
                    message,
                });
                return;
            }
        };
        let sym_name = candidate.name.clone();
        match plugin.quick_add_scalar(candidate, pool) {
            Ok(true) => {
                actions.push(PluginAction::RebuildSlots);
                actions.push(PluginAction::Toast {
                    level: ToastLevel::Success,
                    message: tr!(
                        "已添加到 {}: {}",
                        "Added to {}: {}",
                        plugin.short_label(),
                        sym_name
                    ),
                });
            }
            Ok(false) => {}
            Err(message) => {
                actions.push(PluginAction::Toast {
                    level: ToastLevel::Error,
                    message,
                });
            }
        }
    }

    fn show_composite_dialog(
        &mut self,
        ctx: &egui::Context,
        plugin: &mut dyn MemRWPlugin,
        pool: &mut VariablePool,
        actions: &mut Vec<PluginAction>,
    ) {
        let Some(dialog) = self.composite_dialog.as_mut() else {
            return;
        };
        if dialog.plugin_id != plugin.id() {
            self.composite_dialog = None;
            return;
        }
        match dialog.show(ctx) {
            CompositeAddOutcome::Open => {}
            CompositeAddOutcome::Cancel => {
                self.composite_dialog = None;
            }
            CompositeAddOutcome::Confirm {
                display_name,
                candidate,
            } => match plugin.add_composite_candidate(display_name, candidate, pool) {
                Ok(added) => {
                    self.composite_dialog = None;
                    if added {
                        actions.push(PluginAction::RebuildSlots);
                    }
                }
                Err(error) => {
                    if let Some(dialog) = self.composite_dialog.as_mut() {
                        dialog.error = Some(error);
                    }
                }
            },
        }
    }

    fn show_selected_properties(
        &mut self,
        ui: &mut Ui,
        plugin: &mut dyn MemRWPlugin,
        pool: &mut VariablePool,
        actions: &mut Vec<PluginAction>,
    ) {
        let Some(node_id) = self.tree.selected_node else {
            ui.label(tr!(
                "选择节点以查看属性",
                "Select a node to view its properties"
            ));
            return;
        };
        if self.tree.model.node(node_id).is_none() {
            self.tree.selected_node = None;
            return;
        }

        let model = &self.tree.model;
        let selected_array_indices = &mut self.tree.selected_array_indices;
        let config = self.edit_configs.entry(node_id).or_insert_with(|| {
            NodeEditConfig::from_node(model, node_id, selected_array_indices)
                .expect("valid selected NodeId")
        });
        // Keep path/address synchronized with any ancestor array index change while preserving manual address overrides.
        config.sync_from_model(model, node_id, selected_array_indices, false);

        let mut open_composite_dialog: Option<(String, String, u64)> = None;
        let added = crate::ui::vari_properties_ui(
            ui,
            model,
            node_id,
            config,
            selected_array_indices,
            plugin.supports_composite_variables(),
            |ui, default_name, current_config| {
                let use_composite_modal = current_config.ext_type == ScalarType::Other
                    && plugin.supports_composite_variables()
                    && model.is_expandable_composite(node_id);
                if use_composite_modal {
                    if ui
                        .button(tr!("选择成员并添加...", "Select Members & Add..."))
                        .clicked()
                    {
                        open_composite_dialog = Some((
                            default_name.to_owned(),
                            current_config.name.clone(),
                            current_config.address,
                        ));
                    }
                    return false;
                }
                let mut candidate = || variable_candidate(model, node_id, current_config);
                match plugin.add_variable_ui(ui, node_id.0, default_name, &mut candidate, pool) {
                    Ok(added) => added,
                    Err(error) => {
                        ui.label(
                            egui::RichText::new(error).color(crate::ui::theme::danger_text(ui)),
                        );
                        false
                    }
                }
            },
        );
        if let Some((display_name, symbol_name, address)) = open_composite_dialog {
            self.composite_dialog = CompositeAddDialog::new(
                &self.tree.model,
                node_id,
                display_name,
                symbol_name,
                address,
                plugin.id().to_owned(),
            );
        }
        if added {
            actions.push(PluginAction::RebuildSlots);
        }
    }

    fn load_elf(&mut self) -> Result<(), String> {
        let model = load_dwarf_model(&self.elf_path)?;
        self.tree = VariableTreeState::new(model);
        self.loaded_elf_path = Some(self.elf_path.trim().to_owned());
        self.program_generation = self.program_generation.wrapping_add(1).max(1);
        self.edit_configs.clear();
        self.composite_dialog = None;
        Ok(())
    }

    pub fn load_program_path(&mut self, path: String) -> Result<(), String> {
        self.elf_path = path;
        self.load_elf()
    }

    pub fn loaded_elf_path(&self) -> Option<&str> {
        self.loaded_elf_path.as_deref()
    }

    pub fn program_generation(&self) -> u64 {
        self.program_generation
    }

    pub fn prepare_config(elf_path: &str, pool: &mut VariablePool) -> Result<DwarfModel, String> {
        if elf_path.trim().is_empty() && pool.iter().next().is_none() {
            return Ok(DwarfModel::default());
        }
        let model = load_dwarf_model(elf_path)?;
        let errors = trace_pool(&model, pool);
        if errors.is_empty() {
            Ok(model)
        } else {
            Err(tr!(
                "配置中的变量追踪失败:\n{}",
                "Variable tracing from the configuration failed:\n{}",
                errors.join("\n")
            ))
        }
    }

    pub fn apply_config_source(&mut self, elf_path: String, model: DwarfModel) {
        self.elf_path = elf_path;
        self.loaded_elf_path =
            (!self.elf_path.trim().is_empty()).then(|| self.elf_path.trim().to_owned());
        self.program_generation = self.program_generation.wrapping_add(1).max(1);
        self.tree = VariableTreeState::new(model);
        self.edit_configs.clear();
        self.composite_dialog = None;
        self.target = None;
        self.drag_state = None;
    }

    pub fn trace_variables(&mut self, pool: &mut VariablePool, actions: &mut Vec<PluginAction>) {
        if let Err(message) = self.load_elf() {
            actions.push(PluginAction::Toast {
                level: ToastLevel::Error,
                message,
            });
            return;
        }

        let errors = trace_pool(&self.tree.model, pool);

        if errors.is_empty() {
            actions.push(PluginAction::Toast {
                level: ToastLevel::Success,
                message: tr!(
                    "追踪完成，所有变量已更新",
                    "Trace complete. All variables updated."
                )
                .to_owned(),
            });
        } else {
            actions.extend(errors.into_iter().map(|message| PluginAction::Toast {
                level: ToastLevel::Error,
                message,
            }));
        }
        actions.push(PluginAction::RebuildSlots);
    }
}

fn variable_tree_window_title(native_title: &str) -> String {
    let owner = native_title
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | ' ')
        })
        .collect::<String>();
    let owner = owner.trim();
    let owner = if owner.is_empty() { "Plugin" } else { owner };
    format!("Variable Tree - {owner}")
}

fn load_dwarf_model(path: &str) -> Result<DwarfModel, String> {
    let path = path.trim();
    dwarf::extract::load_elf_model(path)
}

fn trace_pool(model: &DwarfModel, pool: &mut VariablePool) -> Vec<String> {
    let mut errors = Vec::new();
    for variable in pool.iter_mut() {
        let name = variable.name.clone();
        let path = match SymbolPath::parse(&name) {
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
                variable.size = target.size;
                variable.address = target.address;
                variable.ext_type = target.scalar_type;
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
    errors
}

fn bottom_sheet_handle(ui: &mut Ui, drag_state: &mut Option<(f32, f32)>, height: f32) -> f32 {
    let width = ui.available_width().max(1.0);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, BOTTOM_SHEET_HANDLE_HEIGHT),
        egui::Sense::drag(),
    );
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let colors = theme::palette(ui);
    let color = if response.dragged() || response.hovered() {
        colors.accent
    } else {
        colors.border_strong
    };
    ui.painter().rect_filled(
        egui::Rect::from_center_size(
            egui::pos2(rect.center().x, rect.top() + 11.0),
            egui::vec2(48.0, 4.0),
        ),
        egui::CornerRadius::same(2),
        color,
    );
    let _ = response
        .clone()
        .on_hover_text(tr!("上下拖拽调整高度", "Drag vertically to resize"));

    if response.dragged() {
        if let Some(pointer) = response.interact_pointer_pos() {
            let (origin, initial_height) = *drag_state.get_or_insert((pointer.y, height));
            return initial_height + origin - pointer.y;
        }
    } else {
        *drag_state = None;
    }
    height
}

pub(crate) fn variable_candidate(
    model: &DwarfModel,
    node_id: NodeId,
    config: &NodeEditConfig,
) -> Result<VariableCandidate, String> {
    let node = model
        .node(node_id)
        .ok_or_else(|| tr!("选中的节点不存在", "The selected node does not exist.").to_owned())?;
    let label = if node.is_array_prototype() {
        config
            .name
            .rfind('[')
            .map(|pos| config.name[pos..].to_owned())
            .unwrap_or_else(|| node.name.clone())
    } else {
        node.name.clone()
    };
    if config.ext_type != ScalarType::Other {
        return Ok(VariableCandidate {
            label,
            name: config.name.clone(),
            address: config.address,
            ext_type: config.ext_type,
            size: config.size,
            children: Vec::new(),
        });
    }
    let mut leaf_count = 0usize;
    materialize_candidate_node(
        model,
        node_id,
        label,
        config.name.clone(),
        config.address,
        &mut leaf_count,
    )
}

fn materialize_candidate_node(
    model: &DwarfModel,
    node_id: NodeId,
    label: String,
    name: String,
    address: u64,
    leaf_count: &mut usize,
) -> Result<VariableCandidate, String> {
    let node = model
        .node(node_id)
        .ok_or_else(|| tr!("节点 {} 不存在", "Node {} does not exist.", name))?;
    let mut children = Vec::new();
    match &node.kind {
        NodeKind::Array {
            element,
            count,
            stride,
        } => {
            if *count > 1 && *stride == 0 {
                return Err(tr!(
                    "数组 {} 的元素大小为 0，无法展开",
                    "Elements of array {} have size 0 and cannot be expanded.",
                    name
                ));
            }
            if *count > MAX_COMPOSITE_ADD_LEAVES as u64 {
                return Err(tr!(
                    "数组 {} 长度 {} 超过单次展开上限 {}",
                    "Array {} length {} exceeds single-add limit {}",
                    name,
                    count,
                    MAX_COMPOSITE_ADD_LEAVES
                ));
            }
            for index in 0..*count {
                let offset = index.checked_mul(*stride).ok_or_else(|| {
                    tr!(
                        "数组 {} 的元素偏移溢出",
                        "Element offset overflow for array {}.",
                        name
                    )
                })?;
                let child_address = address.checked_add(offset).ok_or_else(|| {
                    tr!(
                        "数组 {} 的元素地址溢出",
                        "Element address overflow for array {}.",
                        name
                    )
                })?;
                children.push(materialize_candidate_node(
                    model,
                    *element,
                    format!("[{index}]"),
                    format!("{name}[{index}]"),
                    child_address,
                    leaf_count,
                )?);
            }
        }
        NodeKind::Composite { .. } => {
            for &child_id in &node.children {
                let Some(child) = model.node(child_id) else {
                    continue;
                };
                let NodeLocation::FieldOffset(field_offset) = child.location else {
                    continue;
                };
                let child_address = address.checked_add(field_offset).ok_or_else(|| {
                    tr!(
                        "字段 {}.{} 的地址溢出",
                        "Address overflow for field {}.{}",
                        name,
                        child.name
                    )
                })?;
                let child_name = format!("{name}.{}", child.name);
                children.push(materialize_candidate_node(
                    model,
                    child_id,
                    child.name.clone(),
                    child_name,
                    child_address,
                    leaf_count,
                )?);
            }
        }
        _ => {}
    }

    let ext_type = if children.is_empty() {
        let st = node.default_scalar_type();
        if st.is_readable() {
            *leaf_count += 1;
            if *leaf_count > MAX_COMPOSITE_ADD_LEAVES {
                return Err(tr!(
                    "展开叶子数超过单次上限 {}",
                    "Expanded leaf count exceeds single-add limit {}",
                    MAX_COMPOSITE_ADD_LEAVES
                ));
            }
        }
        st
    } else {
        ScalarType::Other
    };
    Ok(VariableCandidate {
        label,
        name,
        address,
        ext_type,
        size: node.size,
        children,
    })
}

#[cfg(test)]
mod tests {
    use eframe::egui;

    use crate::dwarf::model::{
        CompositeKind, DwarfModel, DwarfNode, ModelCuInfo, NodeId, NodeKind, NodeLocation,
    };
    use crate::model::{ScalarType, VariablePool, VariableSpec};
    use crate::ui::variable_tree_state::NodeEditConfig;

    use super::{
        BOTTOM_SHEET_HANDLE_HEIGHT, VARIABLE_TREE_LAYER_ORDER, VariableTreePanel,
        bottom_sheet_handle, trace_pool, variable_candidate, variable_tree_window_title,
    };

    #[test]
    fn native_variable_tree_titles_are_ascii_only() {
        assert_eq!(variable_tree_window_title("Chart"), "Variable Tree - Chart");
        assert_eq!(variable_tree_window_title("Table"), "Variable Tree - Table");
        assert_eq!(variable_tree_window_title("插件-x"), "Variable Tree - -x");
        assert_eq!(variable_tree_window_title("插件"), "Variable Tree - Plugin");
        assert!(variable_tree_window_title("插件").is_ascii());
    }

    #[test]
    fn variable_tree_keeps_foreground_available_for_toasts() {
        assert!(VARIABLE_TREE_LAYER_ORDER < egui::Order::Foreground);
    }

    #[test]
    fn popped_tree_no_longer_blocks_or_closes_with_its_host_viewport() {
        let mut panel = VariableTreePanel::new(DwarfModel::default());
        let viewport_id = egui::ViewportId::ROOT;
        panel.open("chart", viewport_id);
        assert!(panel.is_open_in(viewport_id, Some("chart")));
        assert!(!panel.is_open_in(viewport_id, Some("table")));

        panel.target.as_mut().unwrap().popped = true;
        assert!(!panel.is_open_in(viewport_id, Some("chart")));

        panel.close_in(viewport_id);
        assert!(panel.target.is_some());
    }

    #[test]
    fn switching_active_plugin_closes_docked_sheet_without_soft_lock() {
        let mut panel = VariableTreePanel::new(DwarfModel::default());
        let viewport_id = egui::ViewportId::ROOT;
        panel.open("chart", viewport_id);
        assert!(panel.is_open_in(viewport_id, Some("chart")));

        panel.close_if_not_plugin(viewport_id, "table");
        assert!(!panel.is_open_in(viewport_id, Some("chart")));
        assert!(!panel.is_open_in(viewport_id, Some("table")));
    }

    #[test]
    fn opening_tree_preserves_popout_and_retargets_the_requesting_plugin() {
        let mut panel = VariableTreePanel::new(DwarfModel::default());
        panel.open("chart", egui::ViewportId::ROOT);
        panel.target.as_mut().unwrap().popped = true;
        let table_viewport = egui::ViewportId::from_hash_of("table_viewport");

        panel.open("table", table_viewport);

        let target = panel.target.as_ref().unwrap();
        assert!(target.popped);
        assert_eq!(target.plugin_id, "table");
        assert_eq!(target.viewport_id, table_viewport);
    }

    #[test]
    fn materializes_every_array_element_from_the_prototype() {
        // Node 0: state (Struct @ 0x2000_0000, size 10)
        // Node 1: value (u32 @ +0)
        // Node 2: samples (u16[3] @ +4, size 6)
        // Node 3: prototype (u16, size 2)
        let nodes = vec![
            DwarfNode {
                parent: None,
                name: "state".to_owned(),
                type_name: "State".to_owned(),
                kind: NodeKind::Composite {
                    kind: CompositeKind::Struct,
                },
                location: NodeLocation::Absolute(0x2000_0000),
                size: 10,
                children: vec![NodeId(1), NodeId(2)],
            },
            DwarfNode {
                parent: Some(NodeId(0)),
                name: "value".to_owned(),
                type_name: "uint32_t".to_owned(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U32,
                },
                location: NodeLocation::FieldOffset(0),
                size: 4,
                children: Vec::new(),
            },
            DwarfNode {
                parent: Some(NodeId(0)),
                name: "samples".to_owned(),
                type_name: "uint16_t[3]".to_owned(),
                kind: NodeKind::Array {
                    element: NodeId(3),
                    count: 3,
                    stride: 2,
                },
                location: NodeLocation::FieldOffset(4),
                size: 6,
                children: vec![NodeId(3)],
            },
            DwarfNode {
                parent: Some(NodeId(2)),
                name: "[0]".to_owned(),
                type_name: "uint16_t".to_owned(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U16,
                },
                location: NodeLocation::ArrayPrototype,
                size: 2,
                children: Vec::new(),
            },
        ];
        let model = DwarfModel::new(
            vec![ModelCuInfo {
                cu_name: "test.c".to_owned(),
                variables: vec![NodeId(0)],
            }],
            nodes,
        );
        let config = NodeEditConfig {
            name: "state".to_owned(),
            address: 0x2000_0000,
            address_draft: "0x20000000".to_owned(),
            address_valid: true,
            address_overridden: false,
            ext_type: ScalarType::Other,
            size: 10,
        };
        let candidate = variable_candidate(&model, NodeId(0), &config).unwrap();
        let samples = &candidate.children[1];
        assert_eq!(samples.children.len(), 3);
        assert_eq!(samples.children[0].name, "state.samples[0]");
        assert_eq!(samples.children[0].address, 0x2000_0004);
        assert_eq!(samples.children[1].address, 0x2000_0006);
        assert_eq!(samples.children[2].address, 0x2000_0008);
    }

    #[test]
    fn rejects_array_address_overflow() {
        let nodes = vec![
            DwarfNode {
                parent: None,
                name: "samples".to_owned(),
                type_name: "uint32_t[2]".to_owned(),
                kind: NodeKind::Array {
                    element: NodeId(1),
                    count: 2,
                    stride: 4,
                },
                location: NodeLocation::Absolute(u64::MAX - 1),
                size: 8,
                children: vec![NodeId(1)],
            },
            DwarfNode {
                parent: Some(NodeId(0)),
                name: "[0]".to_owned(),
                type_name: "uint32_t".to_owned(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U32,
                },
                location: NodeLocation::ArrayPrototype,
                size: 4,
                children: Vec::new(),
            },
        ];
        let model = DwarfModel::new(
            vec![ModelCuInfo {
                cu_name: "test.c".to_owned(),
                variables: vec![NodeId(0)],
            }],
            nodes,
        );
        let config = NodeEditConfig {
            name: "samples".to_owned(),
            address: u64::MAX - 1,
            address_draft: format!("0x{:X}", u64::MAX - 1),
            address_valid: true,
            address_overridden: false,
            ext_type: ScalarType::Other,
            size: 8,
        };
        assert!(variable_candidate(&model, NodeId(0), &config).is_err());
    }

    #[test]
    fn routes_the_panel_to_the_requesting_viewport() {
        let mut panel = VariableTreePanel::new(DwarfModel::default());
        let root = egui::ViewportId::ROOT;
        let popout = egui::ViewportId::from_hash_of("table_popout");

        panel.open("chart", root);
        assert!(panel.is_open_in(root, Some("chart")));
        assert!(!panel.is_open_in(popout, Some("table")));

        panel.open("table", popout);
        assert!(!panel.is_open_in(root, Some("chart")));
        assert!(panel.is_open_in(popout, Some("table")));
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

        let errors = trace_pool(&model, &mut pool);
        assert_eq!(errors.len(), 1);
        let var = pool.get(var_id).unwrap();
        // Original variable entry remained intact.
        assert_eq!(var.address, 0x2000_0000);
        assert_eq!(var.ext_type, ScalarType::U32);
        assert_eq!(var.size, 4);
    }

    #[test]
    fn bottom_sheet_handle_reserves_top_handle_space_above_content() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut drag_state = None;
        let mut sheet_top = 0.0;
        let mut content_top = 0.0;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::Area::new(egui::Id::new("test_sheet"))
                    .fixed_pos(egui::pos2(0.0, 264.0))
                    .show(ui.ctx(), |ui| {
                        ui.set_min_size(egui::vec2(800.0, 336.0));
                        ui.set_max_size(egui::vec2(800.0, 336.0));
                        let frame_resp = egui::Frame::NONE.show(ui, |ui| {
                            ui.set_min_size(egui::vec2(800.0, 336.0));
                            ui.set_max_size(egui::vec2(800.0, 336.0));
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let _ = bottom_sheet_handle(ui, &mut drag_state, 336.0);
                            egui::Frame::NONE
                                .inner_margin(egui::Margin {
                                    left: 12,
                                    right: 12,
                                    top: 6,
                                    bottom: 8,
                                })
                                .show(ui, |ui| {
                                    content_top = ui.label("ELF:").rect.top();
                                });
                        });
                        sheet_top = frame_resp.response.rect.top();
                    });
            },
        );
        assert!(
            content_top - sheet_top >= BOTTOM_SHEET_HANDLE_HEIGHT + 5.0,
            "expected handle + top margin breathing room above ELF bar: sheet_top={sheet_top}, content_top={content_top}"
        );
    }
}
