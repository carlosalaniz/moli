use super::super::{BridgeHandle, PageScriptHost, ReflectorId};
use crate::util::context_host_ptr_from_context_slot;
use anyhow::{Context, bail, ensure};

const NATIVE_BRIDGE_OWNER_SLOT: &str = "__moliNativeBridgeOwner";

struct HasForeignNodeWrappers;

pub(in crate::native_bridge) fn set_bridge_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
) {
    // An isolated world can wrap another Page's nodes with its own prototypes.
    // Keep ordinary Node reads free of private-property lookups in other realms.
    if wrapper.internal_field_count() == 2 {
        let context = wrapper
            .get_creation_context(scope)
            .expect("new wrapper realm");
        if context.get_slot::<HasForeignNodeWrappers>().is_none() {
            let _ = context.set_slot(std::rc::Rc::new(HasForeignNodeWrappers));
        }
    }
    crate::util::set_private_value(scope, wrapper, NATIVE_BRIDGE_OWNER_SLOT, owner.into());
}

fn object_reflector_id(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    field_index: usize,
) -> anyhow::Result<ReflectorId> {
    let value = object
        .get_internal_field(scope, field_index)
        .with_context(|| format!("wrapper is missing reflector field {field_index}"))?;
    // The bridge stores a Number. Read it without a context-dependent ToNumber.
    let number = v8::Local::<v8::Number>::try_from(value)
        .context("wrapper reflector field is not numeric")?
        .value();
    ensure!(
        number.is_finite() && number.fract() == 0.0 && number > 0.0,
        "wrapper reflector field {number} is not a positive integer"
    );
    Ok(ReflectorId::from_raw(number as u64))
}

pub(in crate::native_bridge) fn bridge_handle_from_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, BridgeHandle)> {
    // Detached nodes without a reflector resolve their own creation context
    // on the fallback path. Avoid looking up a bridge owner for them here.
    let field_index = match object.internal_field_count() {
        1 => 0,
        // Field zero holds the host pointer on Window and the type ID on
        // Node instances produced by their interface templates.
        2 => 1,
        count => bail!("wrapper has {count} internal fields, expected 1 or 2"),
    };
    let reflector_id = object_reflector_id(scope, object, field_index)?;
    // Reflector ids belong to the wrapper's native host, not the realm that
    // happens to read an interceptor or borrow an interface method.
    // Fresh platform objects can belong to a receiver realm with a different
    // native host. The private owner retains the producer context and resolves
    // its lifecycle-checked host without storing an unowned raw pointer.
    let context = object
        .get_creation_context(scope)
        .context("native wrapper has no creation context")?;
    let context = if field_index == 0 || context.get_slot::<HasForeignNodeWrappers>().is_some() {
        let object = v8::Local::new(scope, object);
        crate::util::get_private_object(scope, object, NATIVE_BRIDGE_OWNER_SLOT)
            .map_or(Some(context), |owner| owner.get_creation_context(scope))
            .context("native wrapper owner has no creation context")?
    } else {
        context
    };
    let runtime_ptr = context_host_ptr_from_context_slot(context)
        .context("native wrapper's creation context has no PageScriptHost")?;
    let handle = unsafe { &*runtime_ptr }
        .native_bridge()
        .bridge_handle(reflector_id)
        .with_context(|| format!("no bridge identity for reflector id {}", reflector_id.raw()))?;
    if let Some(node) = handle.node_handle() {
        let (owner, node) = unsafe { &*runtime_ptr }
            .native_bridge()
            .identity
            .resolve_node_ownership(scope, runtime_ptr, node)
            .context("native node's owning realm has retired")?;
        return Ok((owner, handle.with_node_handle(node)));
    }
    Ok((runtime_ptr, handle))
}
