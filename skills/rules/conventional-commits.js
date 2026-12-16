// A git commit whose message is not a Conventional Commit. Code decides:
// the message is read from git commit -m (or --message) and checked against
// the format. A commit with no message on its command line (an editor, -F,
// --no-edit) is left alone, as are merges, reverts and fixups.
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


const CONVENTIONAL = /^(feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert)(\([^()]+\))?!?: \S/;
const EXEMPT = /^(Merge |Revert |fixup! |squash! |amend! )/;

// Git's own options that take a value before the subcommand.
const GIT_VALUED = ["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--config-env"];

// A message built by the shell ($MSG, $(cat <<EOF ...), `date`) cannot be
// read from the command line, so it is left alone.
const unreadable = (message) => /[$`]/.test(message);

// The -m message of a git commit in parsed shell commands.
function fromCommands(commands) {
  for (const command of commands) {
    const argv = unwrap(command.argv);
    if (argv[0] !== "git") continue;
    let at = 1;
    while (at < argv.length && argv[at].startsWith("-")) at += GIT_VALUED.includes(argv[at]) ? 2 : 1;
    if (argv[at] !== "commit") continue;
    for (let index = at + 1; index < argv.length; index += 1) {
      const arg = argv[index];
      let message = null;
      if (arg.startsWith("--message=")) message = arg.slice("--message=".length);
      else if (arg === "--message") message = argv[index + 1] ?? null;
      else if (/^-[a-zA-Z]*?m/.test(arg)) message = arg.replace(/^-[a-zA-Z]*?m/, "") || (argv[index + 1] ?? null);
      else continue;
      return message === null || unreadable(message) ? null : message;
    }
  }
  return null;
}

// The same from Code Mode's code, where the command sits in a string.
function fromCode(input) {
  let code = input;
  try {
    code = JSON.parse(input).code ?? input;
  } catch {
    // A clipped input is read as it is.
  }
  const commit = /git(?:\s+-[cC]\s+\S+)*\s+commit\b([^\n]*)/.exec(code);
  if (!commit) return null;
  const message = /(?:\s-[a-zA-Z]*m|\s--message)(?:=|\s+)\\?(["'])(.*?)\\?\1/.exec(commit[1]);
  return message && !unreadable(message[2]) ? message[2] : null;
}

export default {
  schema_version: 2,
  id: "conventional-commits",
  name: "Conventional commit messages",
  on: "tool_result",
  when: {
    tools: ["shell", "execute"],
  },
  steps: [],
  then: {
    delivery: "steer",
    text: "Chauffeur: Use Conventional Commits for commit messages, e.g. `feat(scope): short description` or `fix: ...` (see https://www.conventionalcommits.org/).",
  },
  cooldown_seconds: 120,
  admit(facts) {
    const message = facts.tool === "shell" ? fromCommands(facts.commands) : fromCode(facts.input);
    if (message === null) return false;
    const subject = message.split("\n")[0].trim();
    return subject !== "" && !EXEMPT.test(subject) && !CONVENTIONAL.test(subject);
  },
};