use super::*;

type Visit<'a> = dyn FnMut(&mut Context,&mut Vec<V>,&V) -> Result + 'a;

fn descend(ctx:&mut Context,input:&V,path:&mut Vec<V>,visit:&mut Visit) -> Result {
    traverse(ctx,input,path,|ctx,path,x,close| if close { Ok(()) } else { visit(ctx,path,x) })
}

fn traverse(ctx:&mut Context,input:&V,path:&mut Vec<V>,mut visit:impl FnMut(&mut Context,&mut Vec<V>,&V,bool)->Result) -> Result {
    let mut stack = vec![(input,0)];
    visit(ctx,path,input,false)?;
    while let Some((v,i)) = stack.last_mut() {
        let child = match v {
            V::Array(a) => a.get(*i).map(|x| (V::n(*i),x)),
            V::Obj(o) => o.items.get(*i).map(|(k,x)| (V::Str(k.clone()),x)),
            _ => None,
        };
        if let Some((key,x)) = child {
            *i += 1;
            path.push(key);
            visit(ctx,path,x,false)?;
            stack.push((x,0));
        } else {
            if *i > 0 { visit(ctx,path,v,true)?; }
            stack.pop();
            if !stack.is_empty() { path.pop(); }
        }
    }
    Ok(())
}

impl Expr {
    pub fn is_path(&self) -> bool {
        use Expr::*;
        match self {
            Dot => true,
            Index(a,..) | Each(a,_) | Try(a,None) => a.is_path(),
            Bind(_,_,body) => body.is_path(),
            Binary(Op::Pipe|Op::Comma,a,b) => a.is_path() && b.is_path(),
            If(_,a,b) => a.is_path() && b.is_path(),
            Call(Func::Recurse,a) => a.is_empty(),
            Call(f,_) => matches!(f,Func::Select | Func::Empty | Func::GetPath) || f.predicate(&V::Null).is_some(),
            _ => false,
        }
    }
    fn visit(&self,ctx:&mut Context,input:&V,path:&mut Vec<V>,visit:&mut Visit) -> Result {
        use Expr::*;
        match self {
            Dot => visit(ctx,path,input),
            Index(base,key,optional) => key.eval(ctx,input.clone(),&mut |ctx,k| {
                base.visit(ctx,input,path,&mut |ctx,path,v| {
                    let y = match v.get(&k) { Ok(x) => x, Err(_) if *optional => return Ok(()), Err(e) => return Err(e) };
                    path.push(k.clone());
                    let r = visit(ctx,path,&y);
                    path.pop();
                    r
                })
            }),
            Each(base,optional) => base.visit(ctx,input,path,&mut |ctx,path,v| {
                if *optional && !matches!(v,V::Obj(_) | V::Array(_)) { return Ok(()); }
                v.pairs(|k,x| {
                    path.push(k);
                    let r = visit(ctx,path,x);
                    path.pop();
                    r
                })
            }),
            Binary(Op::Comma,a,b) => { a.visit(ctx,input,path,visit)?; b.visit(ctx,input,path,visit) }
            Binary(Op::Pipe,a,b) => a.visit(ctx,input,path,&mut |ctx,path,x| b.visit(ctx,x,path,visit)),
            Bind(value,pat,body) => value.eval(ctx,input.clone(),&mut |ctx,x| {
                pat.store(ctx,x)?;
                body.visit(ctx,input,path,visit)
            }),
            If(cond,yes,no) => cond.eval(ctx,input.clone(),&mut |ctx,x| (if x.truth() { yes } else { no }).visit(ctx,input,path,visit)),
            Try(body,None) => {
                let mut downstream = false;
                let r = body.visit(ctx,input,path,&mut |ctx,path,x| { let r = visit(ctx,path,x); downstream = r.is_err(); r });
                if !downstream && matches!(r,Err(Stop::Error(_))) { Ok(()) } else { r }
            }
            Call(Func::Recurse,_) => descend(ctx,input,path,visit),
            Call(Func::GetPath,a) => a[0].eval(ctx,input.clone(),&mut |ctx,p| {
                let x = get(input,&p)?;
                let n = path.len();
                if let V::Array(a) = &p { path.extend_from_slice(a); }
                let r = visit(ctx,path,&x);
                path.truncate(n); r
            }),
            Call(_,_) => self.eval(ctx,input.clone(),&mut |ctx,x| visit(ctx,path,&x)),
            _ => unreachable!(),
        }
    }
    fn targets(&self,ctx:&mut Context,input:&V) -> Result<Vec<Vec<V>>> {
        let mut paths = vec![];
        self.visit(ctx,input,&mut vec![],&mut |_,path,_| { paths.push(path.clone()); Ok(()) })?;
        Ok(paths)
    }
    pub fn assign(&self,ctx:&mut Context,input:V,op:Op,rhs:&Expr,out:&mut Emit) -> Result {
        let apply = |ctx:&mut Context,mut root:V,x:V,out:&mut Emit| {
            let mut removed = vec![];
            let mut update = |ctx:&mut Context,root:&mut V,path:&[V]| {
                if op != Op::Pipe { return edit(root,path,op,x.clone()); }
                if let Some(value) = rhs.first(ctx,read(root,path)?)? { write(root,path,value) }
                else { removed.push(path.to_vec()); Ok(()) }
            };
            if self.single() {
                for path in self.targets(ctx,&root)? { update(ctx,&mut root,&path)?; }
            } else {
                self.visit(ctx,&root.clone(),&mut vec![],&mut |ctx,path,_| update(ctx,&mut root,path))?;
            }
            if !removed.is_empty() { prune(&mut root,&mut removed.iter().map(Vec::as_slice).collect::<Vec<_>>())?; }
            out(ctx,root)
        };
        if op == Op::Pipe { return apply(ctx,input,V::Null,out); }
        if rhs.single() {
            let Some(x) = rhs.first(ctx,input.clone())? else { return Ok(()); };
            apply(ctx,input,x,out)
        } else { rhs.eval(ctx,input.clone(),&mut |ctx,x| apply(ctx,input.clone(),x,out)) }
    }
}

pub fn run(ctx:&mut Context,input:V,f:Func,args:&[Expr],out:&mut Emit) -> Result {
    match f {
        Func::ToStream => traverse(ctx,&input,&mut vec![],|ctx,p,x,close| {
            let last = match x {
                V::Array(a) if !a.is_empty() => V::n(a.len()-1),
                V::Obj(o) if !o.items.is_empty() => V::Str(o.items.last().unwrap().0.clone()),
                _ => return out(ctx,V::array(vec![V::array(p.clone()),x.clone()])),
            };
            if close {
                let mut path = p.clone(); path.push(last);
                out(ctx,V::array(vec![V::array(path)]))?;
            }
            Ok(())
        }),
        Func::FromStream => {
            let mut root = V::Null;
            args[0].eval(ctx,input,&mut |ctx,event| {
                let path = event.get(&V::n(0))?;
                let len = path.length()?.num().unwrap();
                if event.length()?.num() == Some(2.) {
                    let value = event.get(&V::n(1))?;
                    match path {
                        V::Array(p) => write(&mut root,&p,value)?,
                        V::Null => root = value,
                        _ => return V::array(vec![V::s("x")]).binary(Op::Add,&path).map(|_| ()),
                    }
                    if len != 0. { return Ok(()); }
                } else if len != 1. { return Ok(()); }
                out(ctx,core::mem::take(&mut root))
            })
        }
        Func::TruncateStream => {
            let slice = V::object([("start",input.clone()),("end",V::Null)]);
            args[0].eval(ctx,input.clone(),&mut |ctx,mut event| {
                let p = event.get(&V::n(0))?;
                if p.length()?.cmp(&input).is_gt() {
                    write(&mut event,&[V::n(0)],p.get(&slice)?)?;
                    out(ctx,event)?;
                }
                Ok(())
            })
        }
        Func::Recurse if !args.is_empty() => {
            let mut parents = vec![];
            let mut next = Some(input);
            let mut initial = true;
            loop {
                if let Some(x) = next.take() {
                    if initial || match args.get(1) {
                        Some(test) => test.first(ctx,x.clone())?.is_some_and(|v| v.truth()),
                        None => true,
                    } {
                        initial = false;
                        out(ctx,x.clone())?;
                        if let Expr::Each(base,optional) = &args[0] {
                            if let Some(v) = base.first(ctx,x)? {
                                match v {
                                    V::Array(_) | V::Obj(_) => parents.push((v,0)),
                                    _ if *optional => (),
                                    _ => return err(format!("Cannot iterate over {}",v.desc())),
                                }
                            }
                        } else { next = args[0].first(ctx,x)?; continue; }
                    }
                }
                let Some((v,i)) = parents.last_mut() else { break; };
                next = match v {
                    V::Array(a) => a.get(*i),
                    V::Obj(o) => o.items.get(*i).map(|p| &p.1),
                    _ => unreachable!(),
                }.cloned();
                if next.is_none() { parents.pop(); } else { *i += 1; }
            }
            Ok(())
        }
        Func::Recurse => descend(ctx,&input,&mut vec![],&mut |ctx,_,v| out(ctx,v.clone())),
        Func::Paths => descend(ctx,&input,&mut vec![],&mut |ctx,path,v| {
            if path.is_empty() { return Ok(()); }
            if let Some(test) = args.first() {
                test.eval(ctx,v.clone(),&mut |ctx,b| if b.truth() { out(ctx,V::array(path.clone())) } else { Ok(()) })
            } else { out(ctx,V::array(path.clone())) }
        }),
        Func::Path => args[0].visit(ctx,&input,&mut vec![],&mut |ctx,path,_| out(ctx,V::array(path.clone()))),
        Func::Pick => {
            let mut selected = V::Null;
            args[0].visit(ctx,&input,&mut vec![],&mut |_,path,v| write(&mut selected,path,v.clone()))?;
            out(ctx,selected)
        }
        Func::Del => {
            let paths = args[0].targets(ctx,&input)?;
            let mut root = input;
            prune(&mut root,&mut paths.iter().map(Vec::as_slice).collect::<Vec<_>>())?;
            out(ctx,root)
        }
        _ => unreachable!(),
    }
}

fn read(input:&V,path:&[V]) -> Result<V> {
    path.iter().try_fold(input.clone(),|v,k| v.get(k))
}
pub fn get(v:&V,path:&V) -> Result<V> {
    let V::Array(p) = path else { return err("Path must be specified as an array"); };
    read(v,p)
}

pub fn set(mut root:V,path:V,value:V) -> Result<V> {
    let V::Array(p) = path else { return err("Path must be specified as an array"); };
    write(&mut root,&p,value)?;
    Ok(root)
}

fn write(v:&mut V,path:&[V],value:V) -> Result { edit(v,path,Op::Set,value) }

fn edit(mut v:&mut V,path:&[V],op:Op,value:V) -> Result {
    for (p,key) in path.iter().enumerate() {
        if matches!(v,V::Null) {
            match key {
                V::Str(_) => *v = V::Obj(Rc::new(Object::new())),
                V::Int(_) | V::Num(_) | V::Dec(_) | V::Obj(_) => *v = V::array(vec![]),
                _ => (),
            }
        }
        v = match (v,key) {
            (V::Obj(o),V::Str(k)) => {
                let o = Rc::make_mut(o);
                let i = o.find(k).unwrap_or_else(|| { o.put(k.clone(),V::Null); o.items.len()-1 });
                &mut o.items[i].1
            }
            (V::Array(a),V::Int(_) | V::Dec(_) | V::Num(_)) => {
                let n = key.num().unwrap();
                let Some(i) = ops::index(n,a.len()) else { return err("Out of bounds negative array index"); };
                if i >= (1<<29) { return err("Array index too large"); }
                let a = Rc::make_mut(a);
                if i >= a.len() { a.resize(i+1,V::Null); }
                &mut a[i]
            }
            (V::Array(a),V::Obj(s)) => {
                let range = ops::bounds(s,a.len())?;
                let mut slice = V::array(a[range.clone()].to_vec());
                edit(&mut slice,&path[p+1..],op,value)?;
                let V::Array(items) = slice else { return err("A slice of an array can only be assigned another array"); };
                Rc::make_mut(a).splice(range,items.iter().cloned());
                return Ok(());
            }
            (V::Str(_),V::Obj(_)) => return err("Cannot update string slices"),
            (v,key) => {
                v.get(key)?;
                return err(format!("Cannot update field at {} index of {}",key.kind(),v.kind()));
            }
        };
    }
    *v = if op == Op::Set { value } else { core::mem::take(v).binary(op,&value)? };
    Ok(())
}

pub fn delete(mut root:V,paths:&V) -> Result<V> {
    let V::Array(paths) = paths else { return err("Paths must be specified as an array"); };
    let mut parts = vec![];
    for path in paths.iter() {
        let V::Array(p) = path else { return err(format!("Path must be specified as array, not {}",path.kind())); };
        parts.push(p.as_slice());
    }
    prune(&mut root,&mut parts)?;
    Ok(root)
}

// Group paths by prefix and erase siblings together, so array indices refer to the original.
fn prune(root:&mut V,paths:&mut [&[V]]) -> Result {
    if paths.is_empty() { return Ok(()); }
    paths.sort_unstable_by(|a,b| value::compare(a,b));
    prune_at(root,paths,0)
}

fn prune_at(root:&mut V,paths:&[&[V]],depth:usize) -> Result {
    if paths[0].len() == depth { *root = V::Null; return Ok(()); }
    if matches!(root,V::Null) { return Ok(()); }
    let mut remove = vec![];
    for group in paths.chunk_by(|a,b| a[depth] == b[depth]) {
        let key = &group[0][depth];
        if group[0].len() > depth+1 {
            let mut child = root.get(key)?;
            if matches!(child,V::Null) { continue; }
            prune_at(&mut child,group,depth+1)?;
            write(root,core::slice::from_ref(key),child)?;
            continue;
        }
        match &*root {
            V::Obj(o) => {
                let V::Str(k) = key else { return err(format!("Cannot delete {} field of object",key.kind())); };
                if let Some(i) = o.find(k) { remove.push(i); }
            }
            V::Array(a) => match key {
                V::Int(_) | V::Num(_) | V::Dec(_) => if let Some(i) = ops::index(key.num().unwrap(),a.len()) { remove.push(i); },
                V::Obj(s) => remove.extend(ops::bounds(s,a.len())?),
                _ => return err(format!("Cannot delete {} element of array",key.kind())),
            }
            _ => return err(format!("Cannot delete fields from {}",root.kind())),
        }
    }
    if !remove.is_empty() {
        remove.sort_unstable();
        remove.dedup();
        let (mut i,mut next) = (0,0);
        let mut keep = || {
            let drop = remove.get(next) == Some(&i);
            next += usize::from(drop); i += 1; !drop
        };
        match root {
            V::Obj(o) => { let o = Rc::make_mut(o); o.items.retain(|_| keep()); o.reindex(); }
            V::Array(a) => Rc::make_mut(a).retain(|_| keep()),
            _ => (),
        }
    }
    Ok(())
}
