//! A JavaScript interpreter for Ochre OS, written from the ECMAScript
//! language specification: a lexer with automatic semicolon insertion, a
//! parser to a syntax tree, and a tree-walking evaluator over a heap that is
//! collected between tasks.
//!
//! Language: ES5 and the common parts of later editions (`let`/`const`,
//! arrow functions, classes with `extends`/`super`, fields and accessors,
//! template literals, destructuring, spread and rest, default parameters,
//! `for ... of`, optional chaining, `??`, exponentiation, labelled loops).
//! Not supported: generators, `async` functions that wait for pending
//! promises, tagged templates, symbols, proxies, `eval`, `with`.
//!
//! Every run is bounded: a step budget ([`Interp::step_limit`]), the call
//! depth ([`interp::MAX_CALL_DEPTH`]), the parser's nesting limit, object,
//! array and string size limits, and a step limit for each regular
//! expression match. Running out stops the script with an error that it
//! cannot catch; the embedding program keeps running.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod ast;
pub mod builtins;
pub mod interp;
pub mod lexer;
pub mod parser;
pub mod regex;
pub mod value;

pub use interp::{Ctl, Interp, Kind, NativeCall, NativeFn, Res, Slot};
pub use value::{ObjId, Value};

#[cfg(test)]
mod tests;
