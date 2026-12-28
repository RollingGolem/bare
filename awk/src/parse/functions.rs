use super::*;
use core::mem;

#[derive(Default)]
pub(super) struct Functions {
    pub(super) names: BTreeMap<B, usize>,
    pub(super) locals: BTreeMap<B, Id>,
    defs: Vec<Option<Definition>>,
    scope: Scope,
}
struct Definition { function: Function, scope: Scope, cost: usize }
struct Site { callee: usize, args: Vec<Option<Id>>, allowed: Effect }
#[derive(Default)]
struct Scope { calls: Vec<Site>, effect: Effect, width: usize }
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Effect { #[default] None, Exit, NextFile, Next }

impl Functions {
    pub(super) fn measure(&mut self, n: usize) { self.scope.width = self.scope.width.max(n); }
    pub(super) fn call(&mut self, callee: usize, args: Vec<Expr>) -> Expr {
        let actuals = args.iter().map(|e| if let Arg(i, None) = e { Some(*i) } else { None }).collect();
        self.scope.calls.push(Site { callee, args: actuals, allowed: Effect::None });
        Call(Func::User(callee), args)
    }
}

impl Parser {
    pub(super) fn function_id(&mut self, key: B) -> R<usize> {
        check(!BUILTINS.contains(&key) && !self.ids.contains_key(key) && !self.functions.locals.contains_key(key))?;
        let f = &mut self.functions;
        Ok(*f.names.entry(key).or_insert_with(|| { f.defs.push(None); f.defs.len() - 1 }))
    }
    pub(super) fn definition(&mut self) -> R<()> {
        self.advance();
        self.phase = b"function";
        let key = self.advance();
        check(variable(key))?;
        let i = self.function_id(key)?;
        check(self.functions.defs[i].is_none())?;
        self.need(b"(")?;
        let start = self.names.len();
        if !self.take(b")") {
            loop {
                let k = self.advance();
                check(variable(k) && k != key && !BUILTINS.contains(&k))?;
                check(self.functions.locals.insert(k, self.names.len()).is_none())?;
                self.names.push(k);
                self.vars.push(Binding::default());
                if !self.take(b",") { break; }
                self.newline();
            }
            self.need(b")")?;
        }
        let params = start..self.names.len();
        let outer = mem::take(&mut self.functions.scope);
        self.newline();
        let body = self.block()?;
        self.functions.locals.clear();
        let scope = mem::replace(&mut self.functions.scope, outer);
        self.functions.defs[i] = Some(Definition { function: Function { params, body }, scope, cost: 0 });
        Ok(())
    }
    fn allowed(&self) -> Effect {
        match self.phase { b"" | b"function" => Effect::Next, b"BEGINFILE" => Effect::NextFile, _ => Effect::Exit }
    }
    pub(super) fn transfer(&mut self, effect: Effect) -> R<()> {
        check(effect <= self.allowed())?;
        let scope = &mut self.functions.scope;
        scope.effect = scope.effect.max(effect);
        Ok(())
    }
    pub(super) fn standalone(&mut self) {
        self.functions.scope.calls.last_mut().unwrap().allowed = self.allowed();
    }

    // Resolve callees first. Removing the definition on the way down rejects cycles.
    // Acyclic calls can reuse fixed parameter slots without a runtime stack of frames.
    fn resolve(&mut self, i: usize, budget: usize) -> R<()> {
        let cost = self.functions.defs[i].as_ref().ok_or(())?.cost;
        if cost != 0 { return check(cost <= budget); }
        let mut d = self.functions.defs[i].take().ok_or(())?;
        // Bound both the number of calls and their combined expression depth.
        let own = d.scope.width.max(32);
        check(own <= budget)?;
        d.cost = own + self.resolve_calls(&mut d.scope, budget - own)?;
        self.functions.defs[i] = Some(d);
        Ok(())
    }
    fn resolve_calls(&mut self, scope: &mut Scope, budget: usize) -> R<usize> {
        let mut cost = 0;
        for site in scope.calls.drain(..) {
            self.resolve(site.callee, budget)?;
            let d = self.functions.defs[site.callee].as_ref().unwrap();
            cost = cost.max(d.cost);
            check(d.scope.effect <= site.allowed)?;
            scope.effect = scope.effect.max(d.scope.effect);
            let params = d.function.params.clone();
            check(site.args.len() <= params.len())?;
            for (arg, p) in site.args.into_iter().zip(params) {
                let kind = self.vars[p].kind;
                if let Some(i) = arg {
                    self.bind(i, kind)?;
                    if self.vars[p].written { self.array_target(i)?; }
                } else { check(kind != Kind::Array)?; }
            }
        }
        Ok(cost)
    }
    pub(super) fn link(&mut self) -> R<Vec<Function>> {
        const BUDGET: usize = 1024;
        let mut top = mem::take(&mut self.functions.scope);
        self.resolve_calls(&mut top, BUDGET)?;
        for i in 0..self.functions.defs.len() { self.resolve(i, BUDGET)?; }
        Ok(self.functions.defs.drain(..).map(|d| d.unwrap().function).collect())
    }
}
