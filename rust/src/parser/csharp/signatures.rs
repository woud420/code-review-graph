use super::*;

pub(super) fn test_attribute(name: &str) -> bool {
    let leaf = name.rsplit(['.', ':']).next().unwrap_or(name);
    matches!(
        leaf.strip_suffix("Attribute").unwrap_or(leaf),
        "Test"
            | "TestCase"
            | "TestCaseSource"
            | "TestMethod"
            | "DataTestMethod"
            | "Fact"
            | "Theory"
    )
}

pub(super) fn arity(node: Node<'_>) -> Option<usize> {
    let parameters = child(node, "type_parameter_list")?;
    Some(
        parameters
            .named_children(&mut parameters.walk())
            .filter(|p| p.kind() == "type_parameter")
            .count(),
    )
}

// Preserve existing public identities unless a file declares two arities of
// the same type. Discover collisions before emitting either declaration.
pub(super) fn overloaded(root: Node<'_>, source: &str) -> HashMap<usize, usize> {
    let mut result = HashMap::new();
    if !source.contains('<') {
        return result;
    }
    let mut first = HashMap::new();
    let mut stack = vec![(root, String::new())];
    while let Some((container, parent)) = stack.pop() {
        for node in container.named_children(&mut container.walk()) {
            if !is_type(node) && node.kind() != "namespace_declaration" {
                continue;
            }
            let Some(name) = named(node, "name", source) else {
                continue;
            };
            let key = join(&parent, &name);
            if is_type(node) {
                let count = arity(node).unwrap_or(0);
                let (prior, other) = *first.entry(key.clone()).or_insert((node.id(), count));
                if count != other {
                    if other != 0 {
                        result.insert(prior, other);
                    }
                    if count != 0 {
                        result.insert(node.id(), count);
                    }
                }
            }
            if let Some(body) = node.child_by_field_name("body") {
                stack.push((body, key));
            }
        }
    }
    result
}

impl Input<'_> {
    pub(super) fn signature(&mut self, member: Node<'_>, class: &str) {
        let owner;
        let from = if is_method(member) {
            owner = self.type_name(member, class);
            &owner
        } else if class.is_empty() {
            "<module>"
        } else {
            class
        };
        let signature = match member.kind() {
            "field_declaration" | "event_field_declaration" => {
                child(member, "variable_declaration")
            }
            "method_declaration"
            | "constructor_declaration"
            | "property_declaration"
            | "indexer_declaration"
            | "delegate_declaration"
            | "operator_declaration"
            | "conversion_operator_declaration"
            | "event_declaration" => Some(member),
            _ => None,
        };
        let Some(signature) = signature else { return };
        for field in ["type", "returns"] {
            if let Some(ty) = signature.child_by_field_name(field) {
                self.reference(ty, from);
            }
        }
        if let Some(params) = signature.child_by_field_name("parameters") {
            for p in params.named_children(&mut params.walk()) {
                if let Some(ty) = p.child_by_field_name("type") {
                    self.reference(ty, from);
                }
            }
        }
    }

    fn reference(&mut self, ty: Node<'_>, from: &str) {
        match ty.kind() {
            "identifier" | "qualified_name" | "alias_qualified_name" | "generic_name" => {
                let name = crate::parser::syntax::type_key(ty, self.source, true);
                if !name.is_empty() && !self.type_parameter(ty, &name) {
                    self.edge(ty, "REFERENCES", from, &name, json!({
                        "csharp_reference_kind":"signature","csharp_scopes":scopes(ty,self.source),
                        "source_offset":ty.start_byte()
                    }));
                }
                self.arguments(ty, from);
            }
            "tuple_type" | "type_argument_list" => {
                for element in ty.named_children(&mut ty.walk()) {
                    self.reference(element, from);
                }
            }
            _ => {
                if let Some(inner) = ty.child_by_field_name("type") {
                    self.reference(inner, from);
                }
            }
        }
    }

    fn arguments(&mut self, ty: Node<'_>, from: &str) {
        for part in ty.named_children(&mut ty.walk()) {
            match part.kind() {
                "type_argument_list" => self.reference(part, from),
                "qualified_name" | "generic_name" | "alias_qualified_name" => {
                    self.arguments(part, from)
                }
                _ => {}
            }
        }
    }

    fn type_parameter(&self, ty: Node<'_>, name: &str) -> bool {
        std::iter::successors(ty.parent(), |node| node.parent())
            .filter(|node| {
                is_type(*node) || is_method(*node) || node.kind() == "delegate_declaration"
            })
            .filter_map(|owner| child(owner, "type_parameter_list"))
            .any(|params| {
                params
                    .named_children(&mut params.walk())
                    .any(|p| named(p, "name", self.source).as_deref() == Some(name))
            })
    }
}
