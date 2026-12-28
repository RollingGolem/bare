use bare::math::{evaluate, Op};

fn real(op: Op, x: f64, y: f64) -> f64 {
    evaluate(op, x, y).unwrap_or_else(|| crate::over("a power without the processor's help"))
}

pub fn exp(x: f64) -> f64 { real(Op::Exp, x, 0.0) }
pub fn pow(x: f64, y: f64) -> f64 { real(Op::Pow, x, y) }
pub fn log(x: f64) -> f64 { real(Op::Log, x, 0.0) }
pub fn log2(x: f64) -> f64 { real(Op::Log2, x, 0.0) }
