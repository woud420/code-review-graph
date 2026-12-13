use super::*;
use crate::model::{
    Call,
    syntax::{Site, receiver_type},
};

impl<'s> Input<'s> {
    pub(super) fn collect_calls(
        &mut self,
        n: Node<'_>,
        class: &str,
        caller: &str,
        vars: &mut Bindings<'s>,
    ) {
        let s = self.source;
        if named_type(n) {
            let owner =
                field(n, "name", s).map_or_else(|| class.into(), |name| qualified(class, name));
            for c in children(n) {
                self.collect_calls(c, &owner, caller, &mut HashMap::new());
            }
            return;
        }
        if methods(n) {
            let name = field(n, "name", s).unwrap_or("");
            let identity = qualified(class, name);
            let caller = self
                .file
                .symbols
                .iter()
                .find(|sym| {
                    sym.start_line == n.start_position().row + 1
                        && (sym.name == identity || sym.name.starts_with(&format!("{identity}:S")))
                })
                .map(|sym| sym.name.clone())
                .unwrap_or(identity);
            let mut locals = parameters(n, s).collect();
            for c in children(n) {
                self.collect_calls(c, class, &caller, &mut locals);
            }
            return;
        }
        if n.kind() == "local_variable_declaration"
            && let Some(t) = field(n, "type", s)
        {
            for d in children(n)
                .into_iter()
                .filter(|c| c.kind() == "variable_declarator")
            {
                if let Some(name) = field(d, "name", s) {
                    vars.insert(name, t);
                }
            }
        }
        match n.kind() {
            "method_invocation" | "method_reference" | "object_creation_expression" => {
                self.record_call(n, class, caller, vars)
            }
            _ => {}
        }
        for c in children(n) {
            if n.kind() == "if_statement"
                && let Some(cond) = field(n, "condition", s)
            {
                let condition =
                    cond.trim_matches(|c: char| matches!(c, '(' | ')') || c.is_whitespace());
                if (condition == "false" && n.child_by_field_name("consequence") == Some(c))
                    || (condition == "true" && n.child_by_field_name("alternative") == Some(c))
                {
                    continue;
                }
            }
            self.collect_calls(c, class, caller, vars);
        }
    }
    fn record_call(&mut self, n: Node<'_>, class: &str, caller: &str, vars: &Bindings<'s>) {
        let s = self.source;
        let reference = n.kind() == "method_reference";
        let constructor = n.kind() == "object_creation_expression";
        let method = if reference {
            n.named_child(1).map(|v| text(v, s))
        } else if constructor {
            field(n, "type", s).map(base_type)
        } else {
            field(n, "name", s)
        };
        let Some(method) = method else {
            return;
        };
        let obj = if reference {
            n.named_child(0)
        } else {
            n.child_by_field_name("object")
        };
        let receiver = obj.and_then(|o| match o.kind() {
            "identifier" | "this" => Some(text(o, s)),
            "field_access" if field(o, "object", s) == Some("this") => field(o, "field", s),
            _ => None,
        });
        let mut extra = json!({});
        if reference {
            extra["call_syntax"] = json!("method_reference");
        }
        let mut target = None;
        if let Some(r) = receiver {
            extra["receiver"] = json!(r);
            let member_type = || self.fields.get(class)?.get(r).copied();
            let ty = if r == "this" {
                Some(class)
            } else if obj.is_some_and(|o| o.kind() == "field_access") {
                member_type()
            } else {
                vars.get(r).copied().or_else(member_type)
            };
            if let Some(t) = ty {
                let member = qualified(base_type(t), method);
                if self.file.syntax.declarations.contains_key(&member) {
                    extra["receiver_type"] = json!(base_type(t));
                    extra["receiver_resolution"] = json!("typed_receiver");
                    target = Some(member);
                } else if r != "this"
                    && !t.ends_with("[]")
                    && let Some(name) = receiver_type(t)
                    && name != "var"
                    && !self.type_parameters.contains(name)
                {
                    extra["receiver_type"] = json!(name);
                    extra["receiver_resolution"] = json!("typed_receiver_unresolved");
                }
            }
        }
        if target.is_none()
            && receiver.is_none()
            && !obj.is_some_and(|o| {
                !matches!(o.kind(), "this" | "super" | "object_creation_expression")
            })
        {
            target = self
                .file
                .symbols
                .iter()
                .find(|sym| sym.name.rsplit('.').next() == Some(method))
                .map(|sym| sym.name.clone());
        }
        if self.test_file && target.is_none() && obj.is_some() && !reference {
            if receiver.is_none() {
                extra["receiver_form"] = json!("expression");
            }
            if extra.get("receiver_type").is_none() {
                extra["receiver_binding"] = json!("unknown");
            }
        }
        let raw = receiver.map_or_else(|| method.to_owned(), |r| format!("{r}.{method}"));
        let line = n.start_position().row + 1;
        self.file.calls.push(Call {
            caller: caller.into(),
            callee: raw.clone(),
            line,
        });
        self.file.syntax.sites.entry(line).or_default().push(Site {
            caller: caller.into(),
            raw,
            target,
            extra,
        });
    }
}
