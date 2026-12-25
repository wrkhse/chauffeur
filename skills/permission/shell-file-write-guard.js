// Code settles most requests: a command that clearly writes a project file
// by script is denied, one that writes none and runs no inline script is
// left alone, and what code cannot read goes to the judge: inline scripts and
// in-place edits of files it cannot name (xargs sed -i, find -exec sed -i).
// Commands that run the command after them, with their options that take a
// value; timeout also takes a duration before its command.
const WRAPPERS = {
  sudo: ["-u", "-g", "-C", "-h", "-p", "-U", "-r", "-t"],
  doas: ["-u"],
  env: ["-u", "--unset", "-C", "--chdir", "-S", "--split-string"],
  nice: ["-n", "--adjustment"],
  nohup: [],
  time: ["-f", "--format", "-o", "--output"],
  command: [],
  exec: ["-a"],
  timeout: ["-s", "--signal", "-k", "--kill-after"],
  gtimeout: ["-s", "--signal", "-k", "--kill-after"],
  stdbuf: ["-i", "-o", "-e"],
  xargs: ["-I", "-n", "-P", "-L", "-d", "-E", "-s", "-a"],
};

// A program's name without its folder: /bin/cat is cat.
const base = (word) => word.slice(word.lastIndexOf("/") + 1);

// The command's words after the wrappers that run it, the program named
// without its folder.
function unwrap(argv) {
  let at = 0;
  while (at < argv.length && Object.hasOwn(WRAPPERS, base(argv[at]))) {
    const wrapper = base(argv[at]);
    at += 1;
    while (at < argv.length && (argv[at].startsWith("-") || argv[at].includes("="))) {
      at += WRAPPERS[wrapper].includes(argv[at]) ? 2 : 1;
    }
    if (wrapper.endsWith("timeout")) at += 1;
  }
  const words = argv.slice(at);
  if (words.length) words[0] = base(words[0]);
  return words;
}

// Scratch folders: files under them are not the project's.
const SCRATCH = /^(\/tmp|\/private|\/var)(\/|$)/;

// A substitution that makes a scratch path: mktemp with no template, or with
// one under a scratch folder.
const MKTEMP = /^(\$\(|`)\s*(\/usr\/bin\/)?mktemp(\s+(-[dqu]+|--directory|-[dqu]*t(\s+[\w.-]+)?|"?(\/tmp|\/private|\/var|\$\{?TMPDIR\b)[^\s)`]*))*\s*[)`]$/;

// The shell variables a command line sets, each time, to a scratch path
// (H=$(mktemp -d), D=/tmp/run). One it also sets elsewhere, loops over or
// reads is not known to be scratch.
function scratchVariables(line) {
  const names = new Map();
  const sets = /(?:^|[\s;&|(){])([A-Za-z_]\w*)\+?=("?\$\([^)]*\)"?|"[^"]*"|'[^']*'|`[^`]*`|[^\s;&|)]*)/g;
  for (const [, name, raw] of line.matchAll(sets)) {
    const value = raw.replace(/^["']|["']$/g, "");
    const scratch = MKTEMP.test(value) || (SCRATCH.test(value) && !value.includes(".."));
    names.set(name, scratch && names.get(name) !== false);
  }
  for (const [, name] of line.matchAll(/(?:^|[\s;&|(){])(?:for|read(?:\s+-\w+)*)\s+([A-Za-z_]\w*)/g)) names.set(name, false);
  return new Set([...names].filter(([, scratch]) => scratch).map(([name]) => name));
}

// A path from a folder, with its . and .. followed; one that starts with a
// scratch variable is under /tmp. Null when the shell decides where it is.
function resolved(folder, path, variables) {
  const variable = /^\$(?:(\w+)|\{(\w+)\})(?=\/|$)/.exec(path);
  let whole = path.startsWith("/") ? path : `${folder}/${path}`;
  if (variable && variables.has(variable[1] ?? variable[2])) whole = `/tmp/scratch${path.slice(variable[0].length)}`;
  if (!path || path === "-" || path.startsWith("~") || /[$`*?]/.test(whole)) return null;
  const parts = [];
  for (const part of whole.split("/")) {
    if (part === "..") parts.pop();
    else if (part && part !== ".") parts.push(part);
  }
  return `/${parts.join("/")}`;
}

// Whether a path is scratch by where the command runs: below a variable the
// command sets to a scratch path, or relative to a scratch folder the command
// starts in and never leaves with cd.
function scratchPath(path, facts) {
  const line = facts.command || "";
  const variables = scratchVariables(line);
  const under = (folder) => {
    const file = resolved(folder, path, variables);
    return file !== null && SCRATCH.test(file);
  };
  if (path.startsWith("$")) return under("");
  let folder = facts.workdir || "";
  if (!SCRATCH.test(folder) || !under(folder)) return false;
  for (const [, , target] of line.matchAll(/(^|[\s;&|(){])(?:cd|pushd|popd)(?=[\s;&|)]|$)[ \t]*(?:--[ \t]+)?("[^"]*"|'[^']*'|[^\s;&|)]*)/g)) {
    folder = resolved(folder, target.replace(/^["']|["']$/g, ""), variables);
    if (folder === null || !under(folder)) return false;
  }
  return true;
}

// perl's own switches: they end at its first other word, so an option of the
// program a one-liner runs (qemu -initrd) is not one of them.
function perlSwitches(argv) {
  let at = 1;
  while (at < argv.length && /^-./.test(argv[at]) && argv[at] !== "--") {
    const value = argv[at] === "-I" || (/^-[a-zA-Z0-9]*[eE]$/.test(argv[at]) && !/^-([MmI]|[pnalw0-9]*i)/.test(argv[at]));
    at += value ? 2 : 1;
  }
  return argv.slice(1, at);
}

// A path in the project's own tree: a relative path, or one under the
// workspace. Scratch and run folders, system and home folders,
// dependencies, build output, logs and binaries are not.
function projectFile(path, facts) {
  if (!path || path.startsWith("-") || path.includes("$(")) return false;
  if (/^(\/tmp\/|\/private\/|\/var\/|\/dev\/|\/proc\/|\/etc\/|\/usr\/|\/opt\/|\/System\/|~|\$\{?(RUN|TMPDIR|TMP|HOME)\b)/.test(path)) return false;
  if (/(^|\/)(node_modules|\.cache|\.cargo|\.git|target|dist|build)\//.test(path)) return false;
  if (/\.(log|out|png|jpe?g|gif|webp|ico|pdf|zip|gz|tgz|bin|wasm|sqlite|db)$/i.test(path)) return false;
  if (!path.startsWith("/") && scratchPath(path, facts)) return false;
  const base = facts.workspace || "";
  if (!path.startsWith("/")) return !/^(\/tmp\/|\/private\/|\/var\/)/.test(base);
  return Boolean(facts.workspace) && path.startsWith(facts.workspace.replace(/\/$/, "") + "/");
}

// Output that is a log or a result, not a project file: a .out, .diff or
// .patch file, a file under a top-level logs, output or results folder, or a
// file whose own name ends in log, output or result, such as build-output.txt
// or results.json. CHANGELOG.md, login.ts, results.rs and the source folders
// src/log/ and src/output/ are project files.
const OUTPUT = /\.(out|diff|patch)$|^(\.\/)?(logs?|output|results?)\/|(^|\/)([^/]*[-_.])?(logs?|outputs?|results?)(\.(txt|json|log|out))?$/i;

// Whether a file is output, by its path below the workspace.
function output(file, facts) {
  const root = facts.workspace && facts.workspace.replace(/\/$/, "") + "/";
  return OUTPUT.test(root && file.startsWith(root) ? file.slice(root.length) : file);
}

// Whether a redirect writes a file: > or >> to a path, not a descriptor
// (2>&1, >&2, >&-).
const writes = (redirect) => redirect.op.includes(">")
  && !(redirect.op.endsWith("&") && /^(\d+|-)$/.test(redirect.target));

// The files an in-place editor (sed -i, perl -pi) names, or null when the
// words are not such an editor.
function edited(argv) {
  // perl's module and include flags (-MList::Util, -Ilib) are not -i.
  const switches = argv[0] === "perl" ? /^-[pnaliw0]*i/ : /^-[a-zA-Z]*i/;
  const inPlace = (arg) => switches.test(arg) || arg.startsWith("--in-place");
  const options = argv[0] === "perl" ? perlSwitches(argv) : argv;
  if (!["sed", "gsed", "perl"].includes(argv[0]) || !options.some(inPlace)) return null;
  const files = [];
  let script = argv.includes("-e");
  for (let at = 1; at < argv.length; at += 1) {
    const arg = argv[at];
    if (arg === "-e" || arg === "-f") {
      at += 1;
    } else if (inPlace(arg) && argv[at + 1] === "") {
      at += 1;
    } else if (arg.startsWith("-")) {
      continue;
    } else if (!script) {
      script = true;
    } else {
      files.push(arg);
    }
  }
  return files;
}

// A file that names no path yet: a placeholder (xargs {}) or a substitution.
const unresolved = (file) => /\{\}|\$\(|`/.test(file);

// The project files a command writes by script: sed -i or perl -i on them,
// tee into them, or a > or >> redirect into them.
function written(command, facts) {
  const argv = unwrap(command.argv);
  const name = argv[0] || "";
  const files = (edited(argv) ?? []).filter((file) => !unresolved(file));
  if (name === "tee") files.push(...argv.slice(1).filter((arg) => !arg.startsWith("-")));
  for (const redirect of command.redirects) {
    if (writes(redirect)) files.push(redirect.target);
  }
  return files.filter((file) => !output(file, facts) && projectFile(file, facts));
}

// Whether a sed script holds w, W, e or r as a command, or w or e as a flag
// of s. Regexes, replacements and the text of a, i and c are skipped.
function sedActs(script) {
  const chars = [...script];
  const after = (from, delimiter) => {
    let at = from;
    while (at < chars.length) {
      if (chars[at] === "\\") at += 2;
      else if (chars[at] === delimiter) return at + 1;
      else at += 1;
    }
    return chars.length;
  };
  const until = (from, stops) => {
    const found = chars.slice(from).findIndex((char) => stops.includes(char));
    return found < 0 ? chars.length : from + found;
  };
  let at = 0;
  while (at < chars.length) {
    const command = chars[at];
    at += 1;
    if (command === "/") {
      at = after(at, "/");
    } else if (command === "\\" && at < chars.length) {
      at = after(at + 1, chars[at]);
    } else if ((command === "s" || command === "y") && at < chars.length) {
      const delimiter = chars[at];
      at = after(after(at + 1, delimiter), delimiter);
      while (command === "s" && at < chars.length && !" \t\n;}".includes(chars[at])) {
        if ("we".includes(chars[at])) return true;
        at += 1;
      }
    } else if ("aic".includes(command)) {
      at = until(at, "\n");
    } else if (":btT".includes(command)) {
      at = until(at, ";\n");
    } else if ("wWer".includes(command)) {
      return true;
    }
  }
  return false;
}

// A sed that writes or runs by its script (w, W, e, r), or reads one from a
// file, or an awk whose program writes, pipes or runs (print > file, | cmd,
// system()), or loads a program file.
function scripted(argv) {
  const args = argv.slice(1);
  if (["awk", "gawk", "mawk"].includes(argv[0])) {
    return args.some((arg) => /^-[fiEl]/.test(arg) || /^--(file|include|exec|load|in-place)/.test(arg) || /[>|]|system\(/.test(arg));
  }
  if (!["sed", "gsed"].includes(argv[0])) return false;
  if (args.some((arg) => /^-[a-zA-Z]*f/.test(arg) || arg.startsWith("--file"))) return true;
  const scripts = [];
  let first = null;
  let expressions = false;
  for (let at = 0; at < args.length; at += 1) {
    const arg = args[at];
    if (arg === "-e" || arg === "--expression") {
      expressions = true;
      if (at + 1 < args.length) scripts.push(args[at + 1]);
      at += 1;
    } else if (arg.startsWith("--expression=")) {
      expressions = true;
      scripts.push(arg.slice("--expression=".length));
    } else if (arg === "-l" || arg === "--line-length") {
      at += 1;
    } else if (arg.startsWith("-") && !arg.startsWith("--") && arg.includes("e")) {
      expressions = true;
      const rest = arg.slice(arg.indexOf("e") + 1);
      if (rest === "") {
        if (at + 1 < args.length) scripts.push(args[at + 1]);
        at += 1;
      } else {
        scripts.push(rest);
      }
    } else if (!arg.startsWith("-") && first === null) {
      first = arg;
    }
  }
  if (!expressions && first !== null) scripts.push(first);
  return scripts.some(sedActs);
}

// An interpreter running code given inline (python -c, node -e, a heredoc
// into python), which code cannot read: those go to the judge. Runners that
// start one (uv run, poetry run, npx) count as the interpreter they start. An
// interpreter that reads a pipe and names no script file runs the piped text
// (curl ... | bash, printf ... | sh).
const INTERPRETERS = /^(python[0-9.]*|node|bun|deno|ruby|perl|php|lua|luajit|tsx|ts-node|bash|sh|zsh|osascript)$/;
const RUNNERS = ["uv", "poetry", "pipenv", "pdm", "npx", "bunx", "pnpm", "yarn", "npm"];

function inlineWords(words, heredoc, piped) {
  let argv = words;
  if (RUNNERS.includes(argv[0])) {
    const at = argv.findIndex((arg, index) => index > 0 && INTERPRETERS.test(base(arg)));
    if (at < 0) return false;
    argv = unwrap(argv.slice(at));
  }
  const name = argv[0] || "";
  if (!INTERPRETERS.test(name)) return false;
  const args = argv.slice(1);
  const inlineFlags = ["-c", "-e", "--eval", "-p", "--print", "-", "-s"];
  return heredoc
    || (name === "deno" && argv[1] === "eval")
    || (name === "php" && args.includes("-r"))
    || args.some((arg) => inlineFlags.includes(arg) || /^-[a-zA-Z]*[ce]$/.test(arg))
    || (piped && !args.some((arg) => !arg.startsWith("-")));
}

const inline = (command) => inlineWords(unwrap(command.argv), command.heredoc, command.piped);

// Commands whose files or code this guard cannot read, which go to the judge:
// an in-place editor given no file or a placeholder or substitution (xargs
// sed -i ..., sed -i ... $(git ls-files)); a sed or awk script that writes or
// runs; and find -exec or fd -x running an in-place editor or inline code
// (sh -c '...', python3 -c '...').
function blind(command) {
  const argv = unwrap(command.argv);
  const files = edited(argv);
  if (files && (files.length === 0 || files.some(unresolved))) return true;
  if (scripted(argv)) return true;
  const runs = ["-exec", "-execdir", "-ok", "-okdir", "-x", "--exec", "-X", "--exec-batch"];
  if (!["find", "fd", "fdfind"].includes(argv[0])) return false;
  return argv.some((arg, at) => {
    if (!runs.includes(arg)) return false;
    const words = unwrap(argv.slice(at + 1));
    return edited(words) !== null || scripted(words) || inlineWords(words, false, false);
  });
}

export default {
  schema_version: 1,
  identity: {
    id: "shell-file-write-guard",
    name: "File writes through the shell",
    version: "1.0.0",
  },
  match: {
    events: ["permission.evaluate"],
    actions: ["shell"],
    host_decisions: ["ask", "allow"],
  },
  predicates: {
    required_evidence: ["resource_present"],
    forbidden_evidence: [],
  },
  decision: {
    id: "writes_project_files_by_script",
    type: "noul",
    instructions: "Does this shell command write or change a project file (source, config, tests or docs) by script, instead of the edit, write or patch tools? A project file is one in the project's own tree, such as src/, crates/, packages/, docs/, or a named source or config file like package.json or Cargo.toml. A file downloaded or generated by the same command or session, a file under a run or scratch folder (such as $RUN or /tmp), and a log are not project files. YES: sed -i or perl -pi on a project file, a heredoc or a > or >> redirect into a project file, or a Python or Node script that writes a project file. NO for everything else. In particular NO for saving a download (curl -o, gh api ... > file); output to a run or scratch folder, a log or /dev/null; tools whose job is to write files (formatters, package managers, git, code generators, builds and tests); file management (mkdir, cp, mv, rm, rsync); and commands that only read or run programs.",
    minimum_confidence: 0.4,
    positive_at_or_above: 0.7,
    negative_at_or_below: 0.3,
  },
  outcomes: {
    positive: {
      effect: "deny",
      message: "Chauffeur: change project files with the edit, write, or patch tools, called directly or through Code Mode's execute, not a shell script, heredoc, or redirect. They show the change and keep permission checks working.",
    },
    negative: {
      effect: "abstain",
      message: "Unused: this contract has no opinion on commands that do not write project files.",
    },
    uncertain: {
      effect: "abstain",
      message: "Unused: an unsure answer leaves the command to the other contracts.",
    },
    missing_evidence: {
      effect: "abstain",
      message: "Unused: an empty command is left to the other contracts.",
    },
    judge_failure: {
      effect: "abstain",
      message: "Unused: a failed judgment is left to the other contracts.",
    },
    cooldown: {
      effect: "abstain",
      message: "Unused: this contract has no cooldown.",
    },
  },
  cooldown_seconds: 0,
  decide(facts) {
    if (facts.commands.some((command) => written(command, facts).length > 0)) return "positive";
    if (facts.commands.some((command) => inline(command) || blind(command))) return null;
    return "negative";
  },
};