// Jira through a browser or raw web requests, where its command line
// does it directly. Code decides: a web fetch of Jira's site, a shell
// command that fetches it (curl, wget, or a script making the request), or
// Code Mode code that opens or fetches it. A call that already uses the
// command line is left alone.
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


const SITE = /(^|[\/\s"'@.(])[a-z0-9-]+\.atlassian\.net\b/i;
const CLIS = ["jira"];
const CLI_TEXT = /(^|[\s"'`;&|(])jira\s/;
// Programs that fetch a URL, and code that fetches or browses one.
const FETCHERS = ["curl", "wget", "xh", "http", "https", "lynx", "w3m", "open"];
const FETCHING = /\b(curl|wget|xh|lynx|w3m|webfetch|navigate|playwright|puppeteer|axios|urllib|safari)\b|\bfetch\(|\brequests\.(get|post|put|patch|delete)\b|\bbrowse|browser\b|\bopen\s+["']?https?:/i;

export default {
  schema_version: 2,
  id: "jira-via-browser",
  name: "Jira through a browser",
  on: "tool_result",
  when: {
    tools: ["shell", "webfetch", "execute"],
  },
  steps: [],
  then: {
    delivery: "steer",
    text: "Chauffeur: Use the jira command line for Jira instead of the browser; the skill below shows how.",
    skill: "jira-cli",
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
