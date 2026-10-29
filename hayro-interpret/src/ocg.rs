use hayro_syntax::object::array::ArrayIter;
use hayro_syntax::object::dict::keys::{
    BASE_STATE, D, OC, OCGS, OCPROPERTIES, OFF, ON, P, TYPE, VE,
};
use hayro_syntax::object::dict::names::{ALL_OFF, ALL_ON, AND, ANY_OFF, ANY_ON, NOT, OCMD, OR};
use hayro_syntax::object::{Array, Dict, MaybeRef, Name, Object, ObjectIdentifier};
use hayro_syntax::xref::XRef;
use std::collections::HashSet;
use std::sync::Arc;

const MAX_EXPRESSION_DEPTH: usize = 32;
const MAX_EXPRESSION_OPERANDS: usize = 4096;

#[derive(Default)]
pub(crate) struct OcgConfig {
    enabled: bool,
    inactive_ocgs: HashSet<ObjectIdentifier>,
}

impl OcgConfig {
    pub(crate) fn from_catalog(catalog: &Dict<'_>) -> Self {
        let Some(oc_properties) = catalog.get::<Dict<'_>>(OCPROPERTIES) else {
            return Self::default();
        };

        let Some(config) = oc_properties.get::<Dict<'_>>(D) else {
            return Self::default();
        };

        let mut inactive = HashSet::new();

        if config.get::<Name<'_>>(BASE_STATE).as_deref() == Some(OFF) {
            inactive.extend(ocg_refs(&oc_properties, OCGS));
        }

        for id in ocg_refs(&config, ON) {
            inactive.remove(&id);
        }

        inactive.extend(ocg_refs(&config, OFF));

        Self {
            enabled: true,
            inactive_ocgs: inactive,
        }
    }
}

pub(crate) struct OcgState {
    config: Arc<OcgConfig>,
    resolved_ocg_dicts: HashSet<ObjectIdentifier>,
    visibility_stack: Vec<bool>,
}

impl OcgState {
    pub(crate) fn new(config: Arc<OcgConfig>) -> Self {
        Self {
            config,
            resolved_ocg_dicts: HashSet::new(),
            visibility_stack: Vec::new(),
        }
    }

    pub(crate) fn config(&self) -> &Arc<OcgConfig> {
        &self.config
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    pub(crate) fn is_oc_active(&mut self, dict: &Dict<'_>, xref: &XRef) -> bool {
        if !self.config.enabled {
            return true;
        }

        match dict.get_raw(OC) {
            Some(MaybeRef::Ref(ref_)) => {
                let id: ObjectIdentifier = ref_.into();
                let Some(Object::Dict(oc_dict)) = xref.get::<Object<'_>>(id) else {
                    return true;
                };

                match oc_dict.get::<Name<'_>>(TYPE).as_deref() {
                    Some(OCMD) => self.is_ocmd_active(&oc_dict, xref),
                    _ => {
                        self.resolved_ocg_dicts.insert(id);
                        !self.config.inactive_ocgs.contains(&id)
                    }
                }
            }
            Some(MaybeRef::NotRef(Object::Dict(oc_dict))) => self.is_ocmd_active(&oc_dict, xref),
            _ => true,
        }
    }

    pub(crate) fn begin_single_oc(&mut self, ocg_id: ObjectIdentifier) {
        let is_active = !self.config.enabled || !self.config.inactive_ocgs.contains(&ocg_id);
        let visible = self.is_visible() && is_active;
        self.visibility_stack.push(visible);
    }

    pub(crate) fn begin_ocmd(&mut self, ocmd: &Dict<'_>, xref: &XRef) {
        let is_active = !self.config.enabled || self.is_ocmd_active(ocmd, xref);
        let visible = self.is_visible() && is_active;
        self.visibility_stack.push(visible);
    }

    pub(crate) fn begin_ocg(&mut self, props: &Dict<'_>, ref_id: ObjectIdentifier, xref: &XRef) {
        if !self.config.enabled {
            self.begin_marked_content();
            return;
        }

        match props.get::<Name<'_>>(TYPE).as_deref() {
            Some(OCMD) => self.begin_ocmd(props, xref),
            _ => self.begin_single_oc(ref_id),
        }
    }

    pub(crate) fn begin_marked_content(&mut self) {
        let visible = self.is_visible();
        self.visibility_stack.push(visible);
    }

    pub(crate) fn end_marked_content(&mut self) {
        self.visibility_stack.pop();
    }

    pub(crate) fn depth(&self) -> usize {
        self.visibility_stack.len()
    }

    pub(crate) fn truncate(&mut self, depth: usize) {
        self.visibility_stack.truncate(depth);
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.visibility_stack.last().copied().unwrap_or(true)
    }

    fn is_ocmd_active(&mut self, ocmd: &Dict<'_>, xref: &XRef) -> bool {
        // Fall back to `OCGs` and `P` if `VE` is malformed or exceeds our limits.
        if let Some(expression) = ocmd.get::<Array<'_>>(VE)
            && let Some(active) = self.evaluate_expression(&expression, xref)
        {
            return active;
        }

        let policy = ocmd
            .get::<Name<'_>>(P)
            .and_then(|n| OcmdPolicy::from_name(n.as_ref()))
            .unwrap_or(OcmdPolicy::AnyOn);

        match ocmd.get_raw(OCGS) {
            Some(MaybeRef::NotRef(Object::Array(arr))) => self.eval_ocg_array(&arr, policy, xref),
            Some(MaybeRef::Ref(ref_)) => {
                let id: ObjectIdentifier = ref_.into();
                if self.resolved_ocg_dicts.contains(&id) {
                    return self.eval_single_ocg_policy(id, policy);
                }

                match xref.get::<Object<'_>>(id) {
                    Some(Object::Array(arr)) => self.eval_ocg_array(&arr, policy, xref),
                    Some(Object::Dict(_)) => {
                        self.resolved_ocg_dicts.insert(id);
                        self.eval_single_ocg_policy(id, policy)
                    }
                    _ => true,
                }
            }
            _ => true,
        }
    }

    fn eval_ocg_array(&mut self, arr: &Array<'_>, policy: OcmdPolicy, xref: &XRef) -> bool {
        let mut has_ocg = false;

        for item in arr.raw_iter() {
            let Some(ref_) = item.as_obj_ref() else {
                continue;
            };

            let id: ObjectIdentifier = ref_.into();
            if !self.is_ocg_dict(id, xref) {
                continue;
            }

            has_ocg = true;
            let active = !self.config.inactive_ocgs.contains(&id);

            match policy {
                OcmdPolicy::AllOn if !active => return false,
                OcmdPolicy::AnyOn if active => return true,
                OcmdPolicy::AnyOff if !active => return true,
                OcmdPolicy::AllOff if active => return false,
                _ => {}
            }
        }

        if !has_ocg {
            return true;
        }

        match policy {
            OcmdPolicy::AllOn | OcmdPolicy::AllOff => true,
            OcmdPolicy::AnyOn | OcmdPolicy::AnyOff => false,
        }
    }

    fn eval_single_ocg_policy(&self, id: ObjectIdentifier, policy: OcmdPolicy) -> bool {
        let active = !self.config.inactive_ocgs.contains(&id);
        match policy {
            OcmdPolicy::AllOn | OcmdPolicy::AnyOn => active,
            OcmdPolicy::AnyOff | OcmdPolicy::AllOff => !active,
        }
    }

    fn is_ocg_dict(&mut self, id: ObjectIdentifier, xref: &XRef) -> bool {
        if self.resolved_ocg_dicts.contains(&id) {
            return true;
        }

        // Don't cache misses so a later `XRef::repair` can still resolve `id`.
        if matches!(xref.get::<Object<'_>>(id), Some(Object::Dict(_))) {
            self.resolved_ocg_dicts.insert(id);
            true
        } else {
            false
        }
    }

    fn evaluate_expression(&mut self, expression: &Array<'_>, xref: &XRef) -> Option<bool> {
        let mut stack = vec![ExpressionFrame::new(expression, xref)?];
        let mut operands = 0;

        loop {
            let frame = stack.last_mut()?;

            let Some(operand) = frame.operands.next() else {
                let value = frame.finish()?;
                stack.pop();

                match stack.last_mut() {
                    Some(parent) => parent.push(value)?,
                    None => return Some(value),
                }

                continue;
            };

            operands += 1;
            if operands > MAX_EXPRESSION_OPERANDS {
                return None;
            }

            match operand {
                MaybeRef::Ref(ref_) => {
                    let id: ObjectIdentifier = ref_.into();
                    if self.resolved_ocg_dicts.contains(&id) {
                        let active = !self.config.inactive_ocgs.contains(&id);
                        stack.last_mut()?.push(active)?;
                        continue;
                    }

                    match xref.get::<Object<'_>>(id) {
                        Some(Object::Array(nested)) => {
                            if stack.len() == MAX_EXPRESSION_DEPTH {
                                return None;
                            }

                            stack.push(ExpressionFrame::new(&nested, xref)?);
                        }
                        Some(Object::Dict(_)) => {
                            self.resolved_ocg_dicts.insert(id);
                            let active = !self.config.inactive_ocgs.contains(&id);
                            stack.last_mut()?.push(active)?;
                        }
                        _ => {}
                    }
                }
                MaybeRef::NotRef(Object::Array(nested)) => {
                    if stack.len() == MAX_EXPRESSION_DEPTH {
                        return None;
                    }

                    stack.push(ExpressionFrame::new(&nested, xref)?);
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
enum ExpressionOperator {
    And,
    Or,
    Not,
}

impl ExpressionOperator {
    fn from_name(name: &[u8]) -> Option<Self> {
        match name {
            AND => Some(Self::And),
            OR => Some(Self::Or),
            NOT => Some(Self::Not),
            _ => None,
        }
    }
}

struct ExpressionFrame<'a> {
    operator: ExpressionOperator,
    operands: ArrayIter<'a>,
    value: Option<bool>,
}

impl<'a> ExpressionFrame<'a> {
    fn new(expression: &Array<'a>, xref: &XRef) -> Option<Self> {
        let mut operands = expression.raw_iter();
        let operator = match operands.next()? {
            MaybeRef::NotRef(Object::Name(name)) => ExpressionOperator::from_name(name.as_ref())?,
            MaybeRef::Ref(ref_) => {
                let name = xref.get::<Name<'_>>(ref_.into())?;
                ExpressionOperator::from_name(name.as_ref())?
            }
            _ => return None,
        };

        Some(Self {
            operator,
            operands,
            value: None,
        })
    }

    fn push(&mut self, operand: bool) -> Option<()> {
        self.value = Some(match (self.operator, self.value) {
            (ExpressionOperator::And, value) => value.unwrap_or(true) && operand,
            (ExpressionOperator::Or, value) => value.unwrap_or(false) || operand,
            (ExpressionOperator::Not, None) => !operand,
            (ExpressionOperator::Not, Some(_)) => return None,
        });

        Some(())
    }

    fn finish(&self) -> Option<bool> {
        match (self.operator, self.value) {
            (_, Some(value)) => Some(value),
            (ExpressionOperator::Not, None) => None,
            // Treat an empty `And` or `Or` like an OCMD without groups, which is visible.
            (_, None) => Some(true),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
enum OcmdPolicy {
    AllOn,
    AnyOn,
    AnyOff,
    AllOff,
}

impl OcmdPolicy {
    fn from_name(name: &[u8]) -> Option<Self> {
        match name {
            ALL_ON => Some(Self::AllOn),
            ANY_ON => Some(Self::AnyOn),
            ANY_OFF => Some(Self::AnyOff),
            ALL_OFF => Some(Self::AllOff),
            _ => None,
        }
    }
}

fn ocg_refs(dict: &Dict<'_>, key: &[u8]) -> Vec<ObjectIdentifier> {
    let Some(array) = dict.get::<Array<'_>>(key) else {
        return Vec::new();
    };

    array
        .raw_iter()
        .filter_map(|item| item.as_obj_ref().map(ObjectIdentifier::from))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{OcgConfig, OcgState};
    use hayro_syntax::Pdf;
    use hayro_syntax::object::{Dict, ObjectIdentifier};
    use hayro_test_support::PdfBuilder;
    use std::sync::Arc;

    #[test]
    fn xref_misses_are_not_cached_across_repair() {
        let data = PdfBuilder::new()
            .catalog("/OCProperties << /OCGs [5 0 R] /D << /OFF [5 0 R] >> >>")
            .object(4, "<< /Type /OCMD /OCGs [5 0 R] /P /AnyOn >>")
            .object(5, "<< /Type /OCG /Name (Off) >>")
            .object(6, "<< /Dummy true >>")
            .build();
        // Object 5 is marked as free, and resolving object 6 triggers `XRef::repair`.
        let data = set_xref_entry(&data, 5, "0000000000 65535 f");
        let data = set_xref_entry(&data, 6, "0000000001 00000 n");

        let pdf = Pdf::new(data).unwrap();
        let xref = pdf.xref();
        let catalog = xref.get::<Dict<'_>>(xref.root_id()).unwrap();
        let ocmd = xref.get::<Dict<'_>>(ObjectIdentifier::new(4, 0)).unwrap();
        let mut state = OcgState::new(Arc::new(OcgConfig::from_catalog(&catalog)));

        assert!(state.is_ocmd_active(&ocmd, xref));
        assert!(xref.get::<Dict<'_>>(ObjectIdentifier::new(6, 0)).is_some());
        assert!(!state.is_ocmd_active(&ocmd, xref));
    }

    fn set_xref_entry(data: &[u8], number: u32, entry: &str) -> Vec<u8> {
        let header = format!("\n{number} 1\n");
        let start = data
            .windows(header.len())
            .position(|w| w == header.as_bytes())
            .unwrap()
            + header.len();
        let mut data = data.to_vec();
        data[start..start + entry.len()].copy_from_slice(entry.as_bytes());

        data
    }
}
