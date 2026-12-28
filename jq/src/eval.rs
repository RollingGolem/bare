use super::*;
use parse::Pattern;

impl Pattern {
    pub fn store(&self,ctx:&mut Context,value:V) -> Result {
        match self {
            Pattern::Slot(i) => ctx.vars[*i] = value,
            Pattern::Many(parts) => for (key,pat) in parts { pat.store(ctx,value.get(key)?)?; },
        }
        Ok(())
    }
}

fn object(fields:&[(Expr,Expr)],ctx:&mut Context,input:&V,pairs:&mut Vec<(Rc<str>,V)>,out:&mut Emit) -> Result {
    let Some(((key,value),rest)) = fields.split_first() else {
        let mut obj = Object::new();
        obj.items.reserve_exact(pairs.len());
        for (k,v) in pairs.iter() { obj.put(k.clone(),v.clone()); }
        return out(ctx,V::Obj(Rc::new(obj)));
    };
    key.eval(ctx,input.clone(),&mut |ctx,k| {
        let V::Str(k) = k else { return err(format!("Cannot use {} as object key",k.desc())); };
        value.eval(ctx,input.clone(),&mut |ctx,v| {
            pairs.push((k.clone(),v));
            let r = object(rest,ctx,input,pairs,out);
            pairs.pop();
            r
        })
    })
}

impl Expr {
    pub fn collect(&self,ctx:&mut Context,input:V) -> Result<Vec<V>> {
        let mut values = vec![];
        self.eval(ctx,input,&mut |_,x| { values.push(x); Ok(()) })?;
        Ok(values)
    }
    // A stop requested by a downstream filter still belongs to that filter.
    pub fn until(&self,ctx:&mut Context,input:V,mut f:impl FnMut(&mut Context,V)->Result<bool>) -> Result {
        let mut stopped = false;
        let result = self.eval(ctx,input,&mut |ctx,x| {
            if f(ctx,x)? { stopped = true; Err(Stop::Done) } else { Ok(()) }
        });
        if stopped { Ok(()) } else { result }
    }
    pub fn first(&self,ctx:&mut Context,input:V) -> Result<Option<V>> {
        let mut first = None;
        self.until(ctx,input,|_,v| { first = Some(v); Ok(true) })?;
        Ok(first)
    }
    pub fn eval(&self,ctx:&mut Context,input:V,out:&mut Emit) -> Result {
        use Expr::*;
        match self {
            Dot => out(ctx,input),
            Const(v) => out(ctx,v.clone()),
            Var(i) => out(ctx,ctx.vars[*i].clone()),
            Index(base,key,optional) => key.eval(ctx,input.clone(),&mut |ctx,k| {
                base.eval(ctx,input.clone(),&mut |ctx,v| match v.get(&k) {
                    Ok(v) => out(ctx,v),
                    Err(_) if *optional => Ok(()),
                    Err(e) => Err(e),
                })
            }),
            Each(base,optional) => base.eval(ctx,input,&mut |ctx,v| {
                if *optional && !matches!(v,V::Array(_) | V::Obj(_)) { return Ok(()); }
                v.each(|x| out(ctx,x.clone()))
            }),
            Array(a) => { let items = a.collect(ctx,input)?; out(ctx,V::array(items)) }
            Object(fields) => object(fields,ctx,&input,&mut Vec::with_capacity(fields.len()),out),
            Neg(a) => a.eval(ctx,input,&mut |ctx,x| out(ctx,x.negate()?)),
            Binary(Op::Pipe,a,b) => a.eval(ctx,input,&mut |ctx,x| b.eval(ctx,x,out)),
            Binary(Op::Comma,a,b) => { a.eval(ctx,input.clone(),out)?; b.eval(ctx,input,out) }
            Binary(Op::Alt,a,b) => {
                let mut found = false;
                let backup = if matches!(**b,Const(_) | Var(_) | Call(Func::Empty,_)) { V::Null } else { input.clone() };
                a.eval(ctx,input,&mut |ctx,x| if x.truth() { found = true; out(ctx,x) } else { Ok(()) })?;
                if found { Ok(()) } else { b.eval(ctx,backup,out) }
            }
            Binary(op @ (Op::And|Op::Or),a,b) => a.eval(ctx,input.clone(),&mut |ctx,x| {
                if x.truth() == (*op == Op::Or) { out(ctx,V::Bool(x.truth())) }
                else { b.eval(ctx,input.clone(),&mut |ctx,y| out(ctx,V::Bool(y.truth()))) }
            }),
            // Release the right side's input before extending a reduce accumulator.
            Binary(op @ (Op::Add|Op::Sub|Op::Mul),a,b) if matches!(**a,Dot) && b.single() => {
                let Some(y) = b.first(ctx,input.clone())? else { return Ok(()); };
                out(ctx,input.binary(*op,&y)?)
            }
            Binary(op,a,b) => b.eval(ctx,input.clone(),&mut |ctx,y| {
                a.eval(ctx,input.clone(),&mut |ctx,x| out(ctx,x.binary(*op,&y)?))
            }),
            If(cond,yes,no) => cond.eval(ctx,input.clone(),&mut |ctx,c| {
                (if c.truth() { yes } else { no }).eval(ctx,input.clone(),out)
            }),
            Try(body,catch) => {
                let mut downstream = false;
                let r = body.eval(ctx,input,&mut |ctx,x| { let r = out(ctx,x); downstream = r.is_err(); r });
                match r {
                    Err(Stop::Error(e)) if !downstream => match catch { Some(a) => a.eval(ctx,e,out), None => Ok(()) },
                    _ => r,
                }
            }
            Bind(value,pat,body) => value.eval(ctx,input.clone(),&mut |ctx,x| {
                pat.store(ctx,x)?;
                body.eval(ctx,input.clone(),out)
            }),
            Reduce(generator,pat,initial,step,extract) => initial.eval(ctx,input.clone(),&mut |ctx,mut acc| {
                generator.eval(ctx,input.clone(),&mut |ctx,x| {
                    pat.store(ctx,x)?;
                    step.eval(ctx,core::mem::take(&mut acc),&mut |ctx,y| {
                        acc = y;
                        if let Some(e) = extract { e.eval(ctx,acc.clone(),out)?; }
                        Ok(())
                    })
                })?;
                if extract.is_none() { out(ctx,acc) } else { Ok(()) }
            }),
            Assign(op,path,rhs) => path.assign(ctx,input,*op,rhs,out),
            Format(f) => out(ctx,f.apply(&input)?),
            Call(f,args) => f.run(args,ctx,input,out),
            Regex(re) => re.run(ctx,input,out),
        }
    }
}
