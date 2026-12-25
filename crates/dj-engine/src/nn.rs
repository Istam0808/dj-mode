//! Running a small neural network on the processor: the only file that names
//! `rten`, so another runtime would mean rewriting just this one.

use std::path::Path;
use std::sync::Arc;

use rten::{Model, NodeId, RunOptions, Value};
use rten_tensor::prelude::*;

pub struct Net {
    model: Model,
    input: NodeId,
    output: NodeId,
}

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("{0}")]
    Open(String),
    #[error("{0}")]
    Run(String),
}

/// The threads a net runs on.
pub type Pool = Arc<rten::ThreadPool>;

pub fn pool(threads: usize) -> Pool {
    Arc::new(rten::ThreadPool::with_num_threads(threads.max(1)))
}

impl Net {
    pub fn open(path: &Path, input: &str, output: &str) -> Result<Net, NetError> {
        // Bytes, not `Model::load_file`: that one goes by the file's
        // extension and would refuse a name without `.onnx`.
        let onnx = std::fs::read(path).map_err(|e| NetError::Open(e.to_string()))?;
        Net::from_bytes(onnx, input, output)
    }

    pub fn from_bytes(onnx: Vec<u8>, input: &str, output: &str) -> Result<Net, NetError> {
        let open = |e: &dyn std::fmt::Display| NetError::Open(e.to_string());
        let model = Model::load(onnx).map_err(|e| open(&e))?;
        let input = model.node_id(input).map_err(|e| open(&e))?;
        let output = model.node_id(output).map_err(|e| open(&e))?;
        Ok(Net { model, input, output })
    }

    /// Runs on `pool`; checks the output's length against `want`.
    pub fn run(&self, pool: &Pool, shape: [usize; 4], x: Vec<f32>, want: usize) -> Result<Vec<f32>, NetError> {
        let run = |e: &dyn std::fmt::Display| NetError::Run(e.to_string());
        let x = Value::from_shape(shape, x).map_err(|e| run(&e))?;
        let opts = RunOptions::default().with_thread_pool(Some(pool.clone()));
        let [y] = self.model.run_n(vec![(self.input, x.into())], [self.output], Some(opts)).map_err(|e| run(&e))?;
        let y = y.into_tensor::<f32>().ok_or_else(|| NetError::Run("the output is not of numbers".into()))?;
        if y.len() != want {
            return Err(NetError::Run(format!("the output has {} numbers ({:?}), not {want}", y.len(), y.shape())));
        }
        Ok(y.into_data())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Just enough of the protobuf wire format to write a small ONNX file.
    fn varint(mut v: u64, out: &mut Vec<u8>) {
        while v > 127 {
            out.push(v as u8 | 128);
            v >>= 7;
        }
        out.push(v as u8);
    }
    fn int(field: u64, v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        varint(field << 3, &mut out);
        varint(v, &mut out);
        out
    }
    fn bytes(field: u64, v: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        varint(field << 3 | 2, &mut out);
        varint(v.len() as u64, &mut out);
        out.extend_from_slice(v);
        out
    }
    fn text(field: u64, v: &str) -> Vec<u8> {
        bytes(field, v.as_bytes())
    }
    fn ints(name: &str, v: &[u64]) -> Vec<u8> {
        let list: Vec<u8> = v.iter().flat_map(|v| int(8, *v)).collect();
        bytes(5, &[text(1, name), list, int(20, 7)].concat())
    }
    fn float(name: &str, v: f32) -> Vec<u8> {
        let mut f = vec![2 << 3 | 5];
        f.extend_from_slice(&v.to_le_bytes());
        bytes(5, &[text(1, name), f, int(20, 1)].concat())
    }
    fn node(op: &str, inputs: &[&str], output: &str, attrs: &[Vec<u8>]) -> Vec<u8> {
        let ins: Vec<u8> = inputs.iter().flat_map(|i| text(1, i)).collect();
        bytes(1, &[ins, text(2, output), text(3, output), text(4, op), attrs.concat()].concat())
    }
    fn weights(name: &str, dims: &[u64], v: &[f32]) -> Vec<u8> {
        let d: Vec<u8> = dims.iter().flat_map(|d| int(1, *d)).collect();
        let raw: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        bytes(5, &[d, int(2, 1), text(8, name), bytes(9, &raw)].concat())
    }
    fn port(field: u64, name: &str, dims: &[u64]) -> Vec<u8> {
        let d: Vec<u8> = dims.iter().flat_map(|d| bytes(1, &int(1, *d))).collect();
        let tensor = [int(1, 1), bytes(2, &d)].concat();
        bytes(field, &[text(1, name), bytes(2, &bytes(1, &tensor))].concat())
    }

    const H: usize = 9;
    const W: usize = 13;
    const C: usize = 3;

    fn some(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (s >> 8) as f32 / (1 << 24) as f32 - 0.5
            })
            .collect()
    }

    /// Down by a 5x5 convolution, back up by its opposite, a mask on the
    /// input: the shape of the voice's networks in small.
    fn small(op: &str) -> (Vec<u8>, Vec<f32>, Vec<f32>) {
        let (down, up) = (some(C * 25, 1), some(C * 25, 2));
        let conv = [ints("strides", &[2, 2]), ints("pads", &[2, 2, 2, 2]), ints("kernel_shape", &[5, 5])];
        let graph = [
            node("Conv", &["x", "down"], "a", &conv),
            node(op, &["a"], "b", &[float("alpha", 0.2)]),
            node("ConvTranspose", &["b", "up"], "c", &conv),
            node("Sigmoid", &["c"], "d", &[]),
            node("Mul", &["d", "x"], "y", &[]),
            text(2, "small"),
            weights("down", &[C as u64, 1, 5, 5], &down),
            weights("up", &[C as u64, 1, 5, 5], &up),
            port(11, "x", &[2, 1, H as u64, W as u64]),
            port(12, "y", &[2, 1, H as u64, W as u64]),
        ]
        .concat();
        ([int(1, 7), bytes(7, &graph), bytes(8, &[text(1, ""), int(2, 13)].concat())].concat(), down, up)
    }

    /// The same by plain loops.
    fn by_hand(x: &[f32], down: &[f32], up: &[f32]) -> Vec<f32> {
        let (h, w) = (H.div_ceil(2), W.div_ceil(2));
        let mut y = Vec::new();
        for x in x.chunks_exact(H * W) {
            let mut sum = vec![0.0f32; H * W];
            for c in 0..C {
                for (i, j) in (0..h).flat_map(|i| (0..w).map(move |j| (i, j))) {
                    let cells = || (0..25).filter_map(move |k| {
                        let (a, b) = ((i * 2 + k / 5).checked_sub(2)?, (j * 2 + k % 5).checked_sub(2)?);
                        (a < H && b < W).then_some((k, a * W + b))
                    });
                    let v: f32 = cells().map(|(k, at)| x[at] * down[c * 25 + k]).sum();
                    let v = if v < 0.0 { v * 0.2 } else { v };
                    cells().for_each(|(k, at)| sum[at] += v * up[c * 25 + k]);
                }
            }
            y.extend(sum.iter().zip(x).map(|(s, x)| x / (1.0 + (-s).exp())));
        }
        y
    }

    #[test]
    fn a_small_network_says_what_plain_loops_say() {
        let (onnx, down, up) = small("LeakyRelu");
        let net = Net::from_bytes(onnx, "x", "y").unwrap();
        let x: Vec<f32> = some(2 * H * W, 3).iter().map(|v| v * 8.0).collect();
        let want = by_hand(&x, &down, &up);
        for threads in [1, 3] {
            let y = net.run(&pool(threads), [2, 1, H, W], x.clone(), 2 * H * W).unwrap();
            let far = y.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(far < 1e-5, "{far}");
        }
        assert!(matches!(net.run(&pool(1), [2, 1, H, W], x.clone(), 5), Err(NetError::Run(_))), "a length nobody asked for");
        assert!(matches!(net.run(&pool(1), [2, 1, H, W], x[1..].to_vec(), 5), Err(NetError::Run(_))), "numbers that do not fill the shape");
        assert!(matches!(net.run(&pool(1), [1, 2, H, W], x, 2 * H * W), Err(NetError::Run(_))), "a shape the file does not take");
    }

    #[test]
    fn a_file_that_is_no_network_is_an_error() {
        let bad = |b: Vec<u8>, i: &str, o: &str| match Net::from_bytes(b, i, o) {
            Err(NetError::Open(e)) => println!("{e}"),
            Err(e) => panic!("{e:?}"),
            Ok(_) => panic!("opened"),
        };
        let good = small("LeakyRelu").0;
        bad(vec![], "x", "y");
        bad(b"<html>not found</html>".to_vec(), "x", "y");
        bad(some(5000, 9).iter().flat_map(|x| x.to_le_bytes()).collect(), "x", "y");
        bad(good[..good.len() / 2].to_vec(), "x", "y");
        bad(small("NoSuchThing").0, "x", "y");
        bad(good.clone(), "input", "y");
        bad(good, "x", "output");
        assert!(matches!(Net::open(Path::new("/nowhere/at.onnx"), "x", "y"), Err(NetError::Open(_))));
    }

    #[test]
    fn a_network_can_go_to_another_thread() {
        fn check<T: Send + Sync>() {}
        check::<Net>();
        check::<Pool>();
    }
}
