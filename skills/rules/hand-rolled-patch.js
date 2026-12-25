// Changing project files by script: sed -i or perl -i on them, tee or a
// redirect into them. Code decides from the parsed commands. A Python or
// Node script that writes files is left to the shell write guard, which asks
// the judge before it runs.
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

// A path in the project's own tree: relative to the working folder, or under
// the workspace. Scratch and run folders, system and home folders,
// dependencies, build output, logs and binaries are not.
function projectFile(path, facts) {
  if (!path || path.startsWith("-") || path.includes("$(")) return false;
  if (/^(\/tmp\/|\/private\/|\/var\/|\/dev\/|\/proc\/|\/etc\/|\/usr\/|\/opt\/|\/System\/|~|\$\{?(RUN|TMPDIR|TMP|HOME)\b)/.test(path)) return false;
  if (/(^|\/)(node_modules|\.cache|\.cargo|\.git|target|dist|build)\//.test(path)) return false;
  if (/\.(log|out|png|jpe?g|gif|webp|ico|pdf|zip|gz|tgz|bin|wasm|sqlite|db)$/i.test(path)) return false;
  if (!path.startsWith("/") && scratchPath(path, facts)) return false;
  const base = facts.workdir || facts.workspace || "";
  if (!path.startsWith("/")) return !/^(\/tmp\/|\/private\/|\/var\/)/.test(base);
  return [facts.workspace, facts.workdir].some((root) => root && path.startsWith(root.replace(/\/$/, "") + "/"));
}

// Output that is a log or a result, not a project file: a .out, .diff or
// .patch file, a file under a top-level logs, output or results folder, or a
// file whose own name ends in log, output or result, such as build-output.txt
// or results.json. CHANGELOG.md, login.ts, results.rs and the source folders
// src/log/ and src/output/ are project files.
const OUTPUT = /\.(out|diff|patch)$|^(\.\/)?(logs?|output|results?)\/|(^|\/)([^/]*[-_.])?(logs?|outputs?|results?)(\.(txt|json|log|out))?$/i;

// Whether a file is output, by its path below the workspace or working folder.
function output(file, facts) {
  const root = [facts.workspace, facts.workdir]
    .filter(Boolean)
    .map((folder) => folder.replace(/\/$/, "") + "/")
    .find((folder) => file.startsWith(folder));
  return OUTPUT.test(root ? file.slice(root.length) : file);
}

// Whether a redirect writes a file: > or >> to a path, not a descriptor
// (2>&1, >&2, >&-).
const writes = (redirect) => redirect.op.includes(">")
  && !(redirect.op.endsWith("&") && /^(\d+|-)$/.test(redirect.target));

// The project files a command writes by script: sed -i or perl -i on them,
// tee into them, or a > or >> redirect into them.
function written(command, facts) {
  const argv = unwrap(command.argv);
  const name = argv[0] || "";
  const files = [];
  // perl's module and include flags (-MList::Util, -Ilib) are not -i.
  const switches = name === "perl" ? /^-[pnaliw0]*i/ : /^-[a-zA-Z]*i/;
  const inPlace = (arg) => switches.test(arg) || arg.startsWith("--in-place");
  const options = name === "perl" ? perlSwitches(argv) : argv;
  if ((name === "sed" || name === "gsed" || name === "perl") && options.some(inPlace)) {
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
  }
  if (name === "tee") files.push(...argv.slice(1).filter((arg) => !arg.startsWith("-")));
  for (const redirect of command.redirects) {
    if (writes(redirect)) files.push(redirect.target);
  }
  return files.filter((file) => !output(file, facts) && projectFile(file, facts));
}

export default {
  schema_version: 2,
  id: "hand-rolled-patch",
  name: "Hand-rolled patch scripts",
  on: "tool_result",
  when: {
    tools: ["shell"],
  },
  steps: [],
  then: {
    delivery: "steer",
    text: "Chauffeur: Change files with the edit, write, or patch tools, called directly or through Code Mode's execute, not scripts, heredocs, or redirects. They show the change and keep permission checks working.",
  },
  cooldown_seconds: 120,
  admit(facts) {
    return facts.commands.some((command) => written(command, facts).length > 0);
  },
};