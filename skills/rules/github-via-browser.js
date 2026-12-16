// GitHub through a browser or raw web requests, where its command line
// does it directly. Code decides: a web fetch of GitHub's site, a shell
// command that fetches it (curl, wget, or a script making the request), or
// Code Mode code that opens or fetches it. A call that already uses the
// command line is left alone.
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


const SITE = /(^|[\/\s"'@.(])(api\.)?github\.com\b/i;
const CLIS = ["gh", "git"];
const CLI_TEXT = /(^|[\s"'`;&|(])(gh|git)\s/;
// Programs that fetch a URL, and code that fetches or browses one.
const FETCHERS = ["curl", "wget", "xh", "http", "https", "lynx", "w3m", "open"];
const FETCHING = /\b(curl|wget|xh|lynx|w3m|webfetch|navigate|playwright|puppeteer|axios|urllib|safari)\b|\bfetch\(|\brequests\.(get|post|put|patch|delete)\b|\bbrowse|browser\b|\bopen\s+["']?https?:/i;

export default {
  schema_version: 2,
  id: "github-via-browser",
  name: "GitHub through a browser",
  on: "tool_result",
  when: {
    tools: ["shell", "webfetch", "execute"],
  },
  steps: [],
  then: {
    delivery: "steer",
    text: "Chauffeur: Use gh for GitHub repository, PR, issue, and action access instead of browsing GitHub. For source files use gh api or gh repo clone as appropriate.",
  },
  cooldown_seconds: 120,
  admit(facts) {
    if (facts.tool === "webfetch") return SITE.test(facts.input);
    if (facts.tool === "shell") {
      return facts.commands.some((command) => {
        const argv = unwrap(command.argv);
        return !CLIS.includes(argv[0])
          && (FETCHERS.includes(argv[0]) || FETCHING.test(argv.join(" ")))
          && argv.some((arg) => SITE.test(arg));
      });
    }
    return !CLI_TEXT.test(facts.input) && FETCHING.test(facts.input) && SITE.test(facts.input);
  },
};