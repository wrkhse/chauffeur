// Shell printers (cat, head, tail, less, sed, awk...) given a project file.
// Code decides: the commands come parsed in facts.commands, so no judge is
// asked. Scripts that print files are left to the shell read guard, which
// asks the judge before they run.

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

// Whether the command's output goes into a file (>, >>, 1>, &>), so the agent
// is not shown it. A descriptor (2>&1, >&2) and the terminal are not a file.
const toFile = (command) => command.redirects.some((redirect) => /^(1|&)?>/.test(redirect.op)
  && !(redirect.op.endsWith("&") && /^(\d+|-)$/.test(redirect.target))
  && !/^\/dev\/(stdout|tty)$/.test(redirect.target));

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

export default {
  schema_version: 2,
  id: "cat-to-read",
  name: "Reading files through the shell",
  on: "tool_result",
  when: {
    tools: ["shell"],
  },
  steps: [],
  then: {
    delivery: "steer",
    text: "Chauffeur: Read project files with the read tool, called directly or through Code Mode's execute, not shell printers or Python/Node file reads, including scripts that print transformed source. Use build tools for compilation and edit or patch tools for changes.",
  },
  cooldown_seconds: 120,
  admit(facts) {
    return facts.commands.some((command, at) => {
      const next = facts.commands[at + 1];
      const shown = !toFile(command)
        && !(next && next.piped && !SHOWS.includes(unwrap(next.argv)[0]));
      return shown && printed(command).some((file) => projectFile(file, facts));
    });
  },
};