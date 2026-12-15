//! Chauffeur's sandboxed JavaScript. A script is an ES module whose default
//! export is an object: its plain data (anything JSON can hold) describes it,
//! and its functions decide. Each call runs in a fresh QuickJS context with
//! no I/O, no imports, a memory cap and a deadline, so a script sees only the
//! facts it is given and cannot keep state between calls.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rquickjs::loader::{BuiltinResolver, ModuleLoader};
use rquickjs::{CatchResultExt, Context, Ctx, Function, Module, Object, Runtime, Value};

/// Bytes of source a script may have.
pub const MAX_SOURCE_BYTES: usize = 32_768;
/// Memory one call may use.
const MEMORY_BYTES: usize = 16 * 1024 * 1024;
const STACK_BYTES: usize = 512 * 1024;
/// How long one call may run before it is stopped.
const DEADLINE: Duration = Duration::from_millis(50);
/// Wraps an object so reading a field it lacks throws; an inherited one such
/// as `toString` is lacking too.
const STRICT: &str = "(object) => new Proxy(object, { get(target, key) { if (typeof key === 'string' && !Object.prototype.hasOwnProperty.call(target, key)) throw new Error('no ' + key); return target[key]; } })";

/// A checked script: its source, its data, and the names of its functions.
#[derive(Clone, PartialEq, Eq)]
pub struct Script {
    name: Arc<str>,
    source: Arc<str>,
    data: serde_json::Value,
    functions: Vec<String>,
}

impl fmt::Debug for Script {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Script")
            .field("name", &self.name)
            .field("functions", &self.functions)
            .finish_non_exhaustive()
    }
}

impl Script {
    /// Run `source` once to read its default export.
    ///
    /// # Errors
    /// Source over [`MAX_SOURCE_BYTES`], a syntax or runtime error, an import,
    /// a default export that is not an object, or one that runs too long.
    pub fn load(name: &str, source: &str) -> Result<Self, String> {
        if source.len() > MAX_SOURCE_BYTES {
            return Err(format!("{name}: over {MAX_SOURCE_BYTES} bytes"));
        }

        let (data, functions) = run(name, source, |ctx, export| {
            let mut functions = Vec::new();

            for key in export.keys::<String>() {
                let key = key.map_err(|error| error.to_string())?;
                let value: Value = export.get(&key).map_err(|error| error.to_string())?;

                if value.is_function() {
                    functions.push(key);
                }
            }
            functions.sort();
            let data = ctx
                .json_stringify(export.clone())
                .map_err(|error| error.to_string())?
                .map(|text| text.to_string())
                .transpose()
                .map_err(|error| error.to_string())?
                .unwrap_or_else(|| "{}".into());

            Ok((data, functions))
        })?;
        let data = serde_json::from_str(&data).map_err(|error| format!("{name}: {error}"))?;

        Ok(Self {
            name: name.into(),
            source: source.into(),
            data,
            functions,
        })
    }

    /// The default export's plain data; functions are left out.
    #[must_use]
    pub const fn data(&self) -> &serde_json::Value {
        &self.data
    }

    /// The default export's functions, sorted.
    #[must_use]
    pub fn functions(&self) -> &[String] {
        &self.functions
    }

    /// Whether the default export has a function named `name`.
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.functions.iter().any(|function| function == name)
    }

    /// Call the default export's function `name` with `argument` and return
    /// what it returns, as JSON (`undefined` is `null`).
    ///
    /// # Errors
    /// No such function, a thrown error, or a call past its memory or
    /// deadline.
    pub fn call(
        &self,
        name: &str,
        argument: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.invoke(name, argument, false)
    }

    /// [`call`](Self::call), where reading a field `argument` lacks throws
    /// rather than giving `undefined`, so a missing fact fails the call.
    ///
    /// # Errors
    /// As [`call`](Self::call), and a missing field read.
    pub fn call_strict(
        &self,
        name: &str,
        argument: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.invoke(name, argument, true)
    }

    fn invoke(
        &self,
        name: &str,
        argument: &serde_json::Value,
        strict: bool,
    ) -> Result<serde_json::Value, String> {
        if !self.has(name) {
            return Err(format!("{}: no function {name}", self.name));
        }

        let argument = argument.to_string();
        let result = run(&self.name, &self.source, |ctx, export| {
            let function: Function = export.get(name).map_err(|error| error.to_string())?;
            let mut argument = ctx
                .json_parse(argument.as_str())
                .map_err(|error| error.to_string())?;
            if strict && argument.is_object() {
                let guard: Function = ctx
                    .eval(STRICT)
                    .catch(ctx)
                    .map_err(|error| error.to_string())?;
                argument = guard
                    .call((argument,))
                    .catch(ctx)
                    .map_err(|error| error.to_string())?;
            }
            let value: Value = function
                .call((argument,))
                .catch(ctx)
                .map_err(|error| error.to_string())?;

            Ok(ctx
                .json_stringify(value)
                .map_err(|error| error.to_string())?
                .map(|text| text.to_string())
                .transpose()
                .map_err(|error| error.to_string())?
                .unwrap_or_else(|| "null".into()))
        })?;

        serde_json::from_str(&result).map_err(|error| format!("{}: {error}", self.name))
    }
}

/// Evaluate the module in a fresh sandbox and hand its default export to `with`.
fn run<T>(
    name: &str,
    source: &str,
    with: impl for<'js> FnOnce(&Ctx<'js>, &Object<'js>) -> Result<T, String>,
) -> Result<T, String> {
    let runtime = Runtime::new().map_err(|error| error.to_string())?;
    let stopped = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    let flag = Arc::clone(&stopped);

    runtime.set_memory_limit(MEMORY_BYTES);
    runtime.set_max_stack_size(STACK_BYTES);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        let late = started.elapsed() > DEADLINE;

        if late {
            flag.store(true, Ordering::Relaxed);
        }
        late
    })));
    // No module may be imported.
    runtime.set_loader(BuiltinResolver::default(), ModuleLoader::default());
    let context = Context::full(&runtime).map_err(|error| error.to_string())?;

    let result = context.with(|ctx| -> Result<T, String> {
        let (module, promise) = Module::declare(ctx.clone(), name, source)
            .catch(&ctx)
            .map_err(|error| error.to_string())?
            .eval()
            .catch(&ctx)
            .map_err(|error| error.to_string())?;
        promise
            .finish::<()>()
            .catch(&ctx)
            .map_err(|error| error.to_string())?;
        let export: Value = module
            .get("default")
            .catch(&ctx)
            .map_err(|error| error.to_string())?;
        let export = export
            .into_object()
            .filter(|object| !object.is_function() && !object.is_array())
            .ok_or("the default export must be an object")?;

        with(&ctx, &export)
    });

    result.map_err(|error| {
        if stopped.load(Ordering::Relaxed) {
            format!("{name}: ran past {} ms", DEADLINE.as_millis())
        } else {
            format!("{name}: {error}")
        }
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const RULE: &str = r#"
const tools = ["shell"];
export default {
  id: "cat-to-read",
  tools,
  admit(facts) { return facts.tool === "shell" && !facts.input.includes("gh "); },
};
"#;

    #[test]
    fn a_scripts_data_and_functions_are_read_and_its_function_runs() {
        let script = Script::load("cat-to-read.js", RULE).unwrap();

        assert_eq!(
            script.data(),
            &json!({ "id": "cat-to-read", "tools": ["shell"] })
        );
        assert!(script.has("admit") && !script.has("tools"));
        assert_eq!(
            script
                .call("admit", &json!({ "tool": "shell", "input": "cat x" }))
                .unwrap(),
            json!(true)
        );
        assert_eq!(
            script
                .call("admit", &json!({ "tool": "shell", "input": "gh pr view" }))
                .unwrap(),
            json!(false)
        );
    }

    #[test]
    fn errors_name_the_script() {
        let thrown = Script::load(
            "t.js",
            "export default { f() { throw new Error('boom') } };",
        )
        .unwrap()
        .call("f", &json!(null))
        .unwrap_err();
        assert!(
            thrown.contains("t.js") && thrown.contains("boom"),
            "{thrown}"
        );

        for (source, error) in [
            ("export default 3;", "must be an object"),
            ("export default [];", "must be an object"),
            ("export default {", "t.js:1:17"),
            ("import fs from 'fs'; export default {};", "fs"),
            ("export default {};", "no function f"),
        ] {
            let found =
                Script::load("t.js", source).and_then(|script| script.call("f", &json!(null)));
            let found = found.unwrap_err();
            assert!(found.contains(error), "{source}: {found}");
        }
    }

    #[test]
    fn a_runaway_or_hungry_script_is_stopped() {
        let forever = Script::load("loop.js", "export default { f() { for (;;) {} } };").unwrap();
        let started = Instant::now();
        let error = forever.call("f", &json!(null)).unwrap_err();
        assert!(error.contains("ran past 50 ms"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(1));

        let hungry = Script::load(
            "hungry.js",
            "export default { f() { const a = []; for (;;) a.push('x'.repeat(1e6)); } };",
        )
        .unwrap();
        assert!(hungry.call("f", &json!(null)).is_err());
    }

    #[test]
    fn a_strict_call_fails_on_a_missing_field() {
        let script = Script::load("s.js", "export default { f(x) { return x.a > 1; } };").unwrap();

        assert_eq!(script.call("f", &json!({})).unwrap(), json!(false));
        assert_eq!(
            script.call_strict("f", &json!({ "a": 2 })).unwrap(),
            json!(true)
        );
        let error = script.call_strict("f", &json!({ "b": 2 })).unwrap_err();
        let inherited = Script::load(
            "t.js",
            "export default { f(x) { return typeof x.toString; } };",
        )
        .unwrap();
        assert!(
            inherited
                .call_strict("f", &json!({}))
                .unwrap_err()
                .contains("no toString")
        );
        assert_eq!(
            inherited
                .call_strict("f", &json!({ "toString": 1 }))
                .unwrap(),
            json!("number")
        );
        assert!(error.contains("no a"), "{error}");
    }

    #[test]
    fn calls_share_no_state_and_reach_no_host() {
        let counter = Script::load(
            "counter.js",
            "let n = 0; export default { f() { n += 1; return [n, typeof globalThis.fetch, typeof globalThis.std, typeof globalThis.os]; } };",
        )
        .unwrap();

        for _ in 0..2 {
            assert_eq!(
                counter.call("f", &json!(null)).unwrap(),
                json!([1, "undefined", "undefined", "undefined"])
            );
        }
    }
}
