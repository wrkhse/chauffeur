// Searching local files from the shell: grep -r anywhere, or rg, grep or git
// grep given paths (rg with none searches the folder). Code decides; a
// search that only filters a pipe, a quiet search or a count drives a script
// and is left alone.

// Commands that run the command after them.
const WRAPPERS = ["sudo", "doas", "env", "nice", "nohup", "time", "command", "exec", "xargs"];

function unwrap(argv) {
  let at = 0;
  while (at < argv.length && WRAPPERS.includes(argv[at])) {
    at += 1;
    while (at < argv.length && (argv[at].startsWith("-") || argv[at].includes("="))) at += 1;
  }
  return argv.slice(at);
}

const GREPS = ["grep", "egrep", "fgrep"];
const SEARCHERS = [...GREPS, "rg", "ag", "ack"];
// Options that take the next word as their value.
const VALUED = ["-e", "-f", "-A", "-B", "-C", "-m", "-g", "-t", "-T", "-M", "-j", "--glob", "--type", "--max-count", "--context", "--after-context", "--before-context", "--regexp", "--file", "--include", "--exclude", "--exclude-dir"];

function searches(command) {
  const argv = unwrap(command.argv);
  const quiet = (arg) => ["-q", "--quiet", "-c", "--count", "--files"].includes(arg);
  if (argv[0] === "git" && argv[1] === "grep") return !argv.some(quiet);
  const name = argv[0];
  if (!SEARCHERS.includes(name)) return false;
  const args = argv.slice(1);
  if (args.some(quiet)) return false;
  const grep = GREPS.includes(name);
  const valued = grep ? VALUED : [...VALUED, "-r", "--replace"];
  let pattern = false;
  let recursive = false;
  const paths = [];
  for (let at = 0; at < args.length; at += 1) {
    const arg = args[at];
    if (valued.includes(arg)) {
      if (["-e", "-f", "--regexp", "--file"].includes(arg)) pattern = true;
      at += 1;
    } else if (arg.startsWith("--")) {
      if (arg === "--recursive" || arg === "--dereference-recursive") recursive = true;
      if (arg.startsWith("--regexp=") || arg.startsWith("--file=")) pattern = true;
    } else if (arg.startsWith("-") && arg.length > 1) {
      if (grep && /^-[a-zA-Z]*[rR]/.test(arg)) recursive = true;
    } else if (!pattern) {
      pattern = true;
    } else {
      paths.push(arg);
    }
  }
  if (paths.length > 0 && paths.every((path) => /\.log$/.test(path) || path === "-" || path.startsWith("/dev/"))) return false;
  if (grep && recursive) return true;
  if (paths.length > 0) return true;
  return !grep && !command.piped;
}

export default {
  schema_version: 2,
  id: "grep-recursive",
  name: "Searching files through the shell",
  on: "tool_result",
  when: {
    tools: ["shell"],
  },
  steps: [],
  then: {
    delivery: "steer",
    text: "Chauffeur: Search file contents with the grep tool, called directly or through Code Mode's execute. When a shell script must search files, use rg, not grep -r: it is faster and respects .gitignore.",
  },
  cooldown_seconds: 120,
  admit(facts) {
    return facts.commands.some(searches);
  },
};
