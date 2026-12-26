//! Compile a Type 4 function and evaluate it. The first byte counts the input bytes that follow.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xberg_native_pdf::functions::Program;

fuzz_target!(|data: &[u8]| {
    let Some((&count, rest)) = data.split_first() else {
        return;
    };
    let (inputs, program) = rest.split_at(usize::from(count % 8).min(rest.len()));
    let Ok(program) = Program::compile(program) else {
        return;
    };
    let inputs: Vec<f64> = inputs.iter().map(|&byte| f64::from(byte) / 255.0).collect();
    let _ = program.evaluate(&inputs);
});
