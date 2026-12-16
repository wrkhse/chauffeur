// Code settles most requests: a shell printer given a project file is
// denied, a command that prints none (or sends its output to a file) and runs
// no inline script is left alone, and inline scripts go to the judge. The host splits a pipeline into
// its commands, so a printer beside a command that may consume its output
// (wc, jq, a script) goes to the judge too.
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

// A path in the project's own tree: relative to the working folder, or under
// the workspace. Scratch and run folders, system and home folders,
// dependencies, build output, logs and binaries are not.
function projectFile(path, facts) {
  if (!path || path.startsWith("-") || path.includes("$(")) return false;
  if (/^(\/tmp\/|\/private\/|\/var\/|\/dev\/|\/proc\/|\/etc\/|\/usr\/|\/opt\/|\/System\/|~|\$\{?(RUN|TMPDIR|TMP|HOME)\b)/.test(path)) return false;
  if (/(^|\/)(node_modules|\.cache|\.cargo|\.git|target|dist|build)\//.test(path)) return false;
  if (/\.(log|out|png|jpe?g|gif|webp|ico|pdf|zip|gz|tgz|bin|wasm|sqlite|db)$/i.test(path)) return false;
  const base = facts.workdir || facts.workspace || "";
  if (!path.startsWith("/")) return !/^(\/tmp\/|\/private\/|\/var\/)/.test(base);
  return [facts.workspace, facts.workdir].some((root) => root && path.startsWith(root.replace(/\/$/, "") + "/"));
}

const PRINTERS = ["cat", "head", "tail", "less", "more", "bat", "nl", "sed", "gsed", "awk", "gawk"];
// What may take a printer's output and still show it to the agent.
const SHOWS = ["head", "tail", "less", "more", "cat", "nl", "sed", "awk", "cut", "sort", "uniq", "tr", "fold", "column"];

function printed(command) {
  const argv = unwrap(command.argv);
  const name = argv[0];
  if (!PRINTERS.includes(name)) return [];
  const args = argv.slice(1);
  if (name.endsWith("sed") && args.some((arg) => /^-[a-zA-Z]*i/.test(arg) || arg.startsWith("--in-place"))) return [];
  const scripted = name.endsWith("sed") || name.endsWith("awk");
  const valued = name === "head" || name === "tail" ? ["-n", "-c"] : scripted ? ["-e", "-f", "-F", "-v"] : [];
  let script = !scripted;
  const files = [];
  for (let at = 0; at < args.length; at += 1) {
    const arg = args[at];
    if (valued.includes(arg)) {
      if (arg === "-e" || arg === "-f") script = true;
      at += 1;
    } else if (arg.startsWith("-") && arg !== "-") {
      continue;
    } else if (!script) {
      script = true;
    } else {
      files.push(arg);
    }
  }
  return files;
}

// Whether the command's output goes into a file (>, >>, 1>, &>), so the agent
// is not shown it. A descriptor (2>&1, >&2) and the terminal are not a file.
const toFile = (command) => command.redirects.some((redirect) => /^(1|&)?>/.test(redirect.op)
  && !(redirect.op.endsWith("&") && /^(\d+|-)$/.test(redirect.target))
  && !/^\/dev\/(stdout|tty)$/.test(redirect.target));

// An interpreter running code given inline (python -c, node -e, a heredoc
// into python), which code cannot read: those go to the judge. Runners that
// start one (uv run, poetry run, npx) count as the interpreter they start. An
// interpreter that reads a pipe and names no script file runs the piped text
// (curl ... | bash, printf ... | sh).
const INTERPRETERS = /^(python[0-9.]*|node|bun|deno|ruby|perl|php|lua|luajit|tsx|ts-node|bash|sh|zsh|osascript)$/;
const RUNNERS = ["uv", "poetry", "pipenv", "pdm", "npx", "bunx", "pnpm", "yarn", "npm"];

function inline(command) {
  let argv = unwrap(command.argv);
  if (RUNNERS.includes(argv[0])) {
    const at = argv.findIndex((arg, index) => index > 0 && INTERPRETERS.test(base(arg)));
    if (at < 0) return false;
    argv = unwrap(argv.slice(at));
  }
  const name = argv[0] || "";
  if (!INTERPRETERS.test(name)) return false;
  const args = argv.slice(1);
  const inlineFlags = ["-c", "-e", "--eval", "-p", "--print", "-", "-s"];
  return command.heredoc
    || (name === "deno" && argv[1] === "eval")
    || (name === "php" && args.includes("-r"))
    || args.some((arg) => inlineFlags.includes(arg) || /^-[a-zA-Z]*[ce]$/.test(arg))
    || (command.piped && !args.some((arg) => !arg.startsWith("-")));
}

const CONSUMERS = ["wc", "jq", "md5", "md5sum", "shasum", "sha256sum", "base64", "xxd", "python", "python3", "node", "grep", "rg"];

export default {
  schema_version: 1,
  identity: {
    id: "shell-file-read-guard",
    name: "File reads through the shell",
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
    id: "reads_project_files_by_shell",
    type: "noul",
    instructions: "Does this shell command show the agent the text of a local project file (source, config, tests or docs), which is the read tool's job? A project file is one in the project's own tree, such as src/, crates/, packages/, docs/, or a named source or config file like package.json or Cargo.toml. A file downloaded or generated by the same command or session, a file under a run or scratch folder (such as $RUN or /tmp), and a log are not project files. YES: cat, head, tail, less, sed -n or awk given a project file path, or a Python or Node script that opens a project file and prints its text or a rewritten version of it. NO for everything else. In particular NO when head, tail, grep or sed only filter another command's output; for running a program or script; searches (rg, grep), listings and counts (ls, find, wc, stat); git commands; builds, tests, linters, formatters and compilers; package managers; remote content (gh api, curl, wget); queries that select fields from structured data (jq, json.load(...)['key']); and binary files.",
    minimum_confidence: 0.4,
    positive_at_or_above: 0.7,
    negative_at_or_below: 0.3,
  },
  outcomes: {
    positive: {
      effect: "deny",
      message: "Chauffeur: Read project source, configuration, tests and docs with the read tool, called directly or through Code Mode's execute, not shell printers or Python/Node file reads, including scripts that print transformed source. Read the file first; use build tools for compilation and edit or patch tools for changes.",
    },
    negative: {
      effect: "abstain",
      message: "Unused: this guard has no opinion on commands that do not bypass the read tool.",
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
    const paths = { workspace: facts.workspace, workdir: "" };
    const printing = facts.commands.some((command) => !toFile(command) && printed(command).some((file) => projectFile(file, paths)));
    if (printing) {
      const consumed = facts.commands.some((command) => CONSUMERS.includes(unwrap(command.argv)[0]));
      return consumed ? null : "positive";
    }
    if (facts.commands.some(inline)) return null;
    return "negative";
  },
};