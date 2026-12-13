//! Typed intents. Only the host stamps the source. No plugin-supplied code
//! runs on the probe thread, and the receiver need not match on plugin types.
use super::*;
use crate::ui::host::PluginKey;

#[derive(Debug)]
pub struct PluginAction {
    source: Option<PluginKey>,
    request: Box<dyn Request>,
}

trait Request: std::fmt::Debug {
    fn deliver(self: Box<Self>, source: PluginKey, ports: &mut dyn ActionPorts);
    #[cfg(test)]
    fn inspect(&self) -> &dyn std::any::Any;
}

impl PluginAction {
    pub(in crate::ui) fn identify(&mut self, key: PluginKey) {
        self.source = Some(key);
    }
    pub fn dispatch(self, ports: &mut dyn ActionPorts) {
        if let Some(source) = self.source {
            self.request.deliver(source, ports);
        }
    }
    pub(crate) fn with_tree_source(mut self) -> Self {
        self.source = Some(PluginKey::TREE);
        self
    }
    #[cfg(test)]
    pub fn request<T: 'static>(&self) -> Option<&T> {
        self.request.inspect().downcast_ref()
    }
}

// Generate a constructor and a typed receiver per operation. Only these
// concrete payloads can cross the UI boundary. Dispatch is a single vcall.
macro_rules! port {
    ($port:ident { $($method:ident : $payload:ident { $($field:ident : $ty:ty),* } )* }) => {
        pub trait $port {
            $(fn $method(&mut self, source:PluginKey, request:$payload);)*
        }
        $(
            #[derive(Debug)]
            pub struct $payload { $(pub $field:$ty),* }
            impl Request for $payload {
                fn deliver(self:Box<Self>,source:PluginKey,ports:&mut dyn ActionPorts){
                    ports.$method(source,*self)
                }
                #[cfg(test)]
                fn inspect(&self)->&dyn std::any::Any {self}
            }
            impl PluginAction {
                pub fn $method($($field:$ty),*)->Self{
                    Self{ source:None, request:Box::new($payload{$($field),*}) }
                }
            }
        )*
    };
}
port!(UiPort {
    open_tree: OpenVariableTree {viewport_id: egui::ViewportId}
    toast: Toast {level: ToastLevel,message:String}
});
port!(BindingPort {
    remove: RemoveVariable {binding_id:BindingId}
    set_enabled: SetVariableEnabled {binding_id:BindingId,enabled:bool}
    set_rate: SetPeriodicRate {binding_id:BindingId,hz:std::num::NonZeroU32}
    clear_history: ClearHistory {}
    reset_timer: ResetAcquisitionTimer {}
});
port!(WritePort {
    write_variable: WriteVariable {
        binding_id: BindingId,
        value: u64
    }
});
port!(RegisterPort {
    read_registers: ReadRegisters {request_id:u64,requests:Vec<RegisterReadRequest>}
    clear_registers: ClearRegisterCache {}
    write_register: WriteRegister {request:RegisterWriteRequest}
});
port!(ProgramPort {
    load_program: LoadProgram {
        path: String,
        trace: bool
    }
});
port!(DebugPort {
    debug: DebugRequest {
        request_id: u64,
        command: DebugCommand
    }
});

pub trait ActionPorts:
    UiPort + BindingPort + WritePort + RegisterPort + ProgramPort + DebugPort
{
}
