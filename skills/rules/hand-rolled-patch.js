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
  if ((name === "sed" || name === "gsed" || name === "perl") && argv.some(inPlace)) {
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