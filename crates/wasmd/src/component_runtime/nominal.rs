//! Resource identity follows instantiated type projections, never local ordinals.
use super::{
    Component, ComponentExecutionError, ComponentExtern, ComponentResourceTable,
    ComponentTypeDefinition, ComponentTypeRef, InstantiationState, OuterEnvironment, TypeContext,
    resource_error,
};
use wasmd_component_types::ComponentResourceIdentity;

impl TypeContext {
    pub(super) fn resource_in(
        &self,
        resources: &ComponentResourceTable,
        index: u32,
    ) -> Result<u32, ComponentExecutionError> {
        let hint = self.resource_identity(index)?;
        let Ok(nominal) = self.nominal(index) else {
            return Ok(hint);
        };
        // Lowering uses the callee's structural type graph but the caller's
        // handle table. Its local ordinal can differ even for the same type.
        let bound = resources
            .lock()?
            .bindings
            .iter()
            .find_map(|(local, bound)| (*bound == nominal).then_some(*local));
        if let Some(local) = bound {
            return Ok(local);
        }
        resources.bind_imported_resource(hint, nominal)
    }
    pub(super) fn nominal(&self, index: u32) -> Result<u64, ComponentExecutionError> {
        let resource = self.resource_identity(index)?;
        self.nominals
            .lock()
            .map_err(|_| resource_error("resource identity lock is poisoned"))?
            .get(&resource)
            .copied()
            .ok_or_else(|| resource_error("unbound nominal resource identity"))
    }

    pub(super) fn bind_nominal(
        &self,
        resources: &ComponentResourceTable,
        index: u32,
        nominal: u64,
    ) -> Result<(), ComponentExecutionError> {
        let resource = self.resource_identity(index)?;
        let mut identities = self
            .nominals
            .lock()
            .map_err(|_| resource_error("resource identity lock is poisoned"))?;
        if identities
            .get(&resource)
            .is_some_and(|bound| *bound != nominal)
        {
            return Err(resource_error(
                "inconsistent nominal resource type projection",
            ));
        }
        identities.insert(resource, nominal);
        let mut table = resources.lock()?;
        table.bindings.insert(resource, nominal);
        table.sealed_bindings.insert(resource);
        Ok(())
    }

    pub(super) fn initialize_nominals(
        &self,
        resources: &ComponentResourceTable,
        outers: &[OuterEnvironment],
    ) -> Result<(), ComponentExecutionError> {
        for &index in self.resources.keys() {
            if let Ok(nominal) = self.nominal(index) {
                self.bind_nominal(resources, index, nominal)?;
                continue;
            }
            let source = &self.definitions[index as usize];
            let nominal = match source {
                ComponentTypeDefinition::Resource {
                    identity: ComponentResourceIdentity::Index(_),
                    ..
                } => Some(resources.universe.fresh_nominal()?),
                ComponentTypeDefinition::Resource {
                    identity: ComponentResourceIdentity::Outer { count, index },
                    ..
                }
                | ComponentTypeDefinition::OuterAlias { count, index } => outers
                    .get(count.saturating_sub(1) as usize)
                    .and_then(|o| o.context.as_ref())
                    .and_then(|c| c.nominal(*index).ok()),
                _ => None,
            };
            if let Some(nominal) = nominal {
                self.bind_nominal(resources, index, nominal)?;
            }
        }
        Ok(())
    }
}

impl InstantiationState {
    pub(super) fn bind_resource_imports(
        &self,
        component: &Component,
    ) -> Result<(), ComponentExecutionError> {
        for &index in self.context.resources.keys() {
            let ComponentTypeDefinition::Resource { identity, .. } =
                &self.context.definitions[index as usize]
            else {
                continue;
            };
            let (instance_index, name) = match identity {
                ComponentResourceIdentity::InstanceExport {
                    instance_index,
                    name,
                } => (*instance_index, name.clone()),
                ComponentResourceIdentity::ImportedInstance {
                    instance_index,
                    group,
                } => {
                    let Some(ComponentTypeRef::Instance(type_index)) = component
                        .metadata
                        .imports
                        .iter()
                        .filter(|i| matches!(i.ty, ComponentTypeRef::Instance(_)))
                        .nth(*instance_index as usize)
                        .map(|i| &i.ty)
                    else {
                        continue;
                    };
                    let Some(ComponentTypeDefinition::Instance {
                        resource_exports, ..
                    }) = self.context.definitions.get(*type_index as usize)
                    else {
                        continue;
                    };
                    let Some((name, _)) = resource_exports.iter().find(|(_, g)| g == group) else {
                        continue;
                    };
                    (*instance_index, name.clone())
                }
                _ => continue,
            };
            let Some(instance) = self.component_instances.get(instance_index as usize) else {
                continue;
            };
            let Some(ComponentExtern::Type(source)) = instance.get_export(&name) else {
                continue;
            };
            // Flattened metadata also projects ordinary exported value types;
            // the instantiated source determines whether this is a resource.
            if !instance.0.context.resources.contains_key(&source) {
                continue;
            }
            let nominal = instance.0.context.nominal(source)?;
            self.context.bind_nominal(&self.resources, index, nominal)?;
        }
        Ok(())
    }
}
