// Wrangler where cf or a Cloudflare MCP tool does the job. Code decides from
// the command: wrangler, directly or through npx, bunx, pnpm or yarn, with a
// subcommand other than tail (live logs) or secret (single secrets), which
// cf does not yet support.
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


const KEPT = ["tail", "secret", "help", "--help", "-h", "--version", "-v"];

function subcommand(argv) {
  let words = unwrap(argv);
  if (["npx", "bunx", "pnpx"].includes(words[0])) {
    words = words.slice(1);
    while (words[0] && words[0].startsWith("-")) words = words.slice(words[0] === "-p" || words[0] === "--package" ? 2 : 1);
  } else if ((words[0] === "pnpm" || words[0] === "npm") && (words[1] === "dlx" || words[1] === "exec")) {
    words = words.slice(2).filter((word) => word !== "--");
  } else if (words[0] === "yarn") {
    words = words.slice(1);
  }
  if (!/^wrangler(@\S+)?$/.test(words[0] || "")) return null;
  return words.slice(1).find((word) => !word.startsWith("-") || KEPT.includes(word)) ?? "";
}

export default {
  schema_version: 2,
  id: "prefer-cf-over-wrangler",
  name: "Prefer cf over Wrangler",
  on: "tool_result",
  when: {
    tools: ["shell", "execute"],
  },
  steps: [],
  then: {
    delivery: "steer",
    text: "Chauffeur: Prefer the cf CLI or a Cloudflare MCP tool over Wrangler for Cloudflare work; cf covers the public Cloudflare API and Workers projects (see https://developers.cloudflare.com/cf/). Keep Wrangler only for live logs (`wrangler tail`) and single secrets, which cf does not yet support.",
  },
  cooldown_seconds: 120,
  admit(facts) {
    const used = facts.tool === "shell"
      ? facts.commands.map((command) => subcommand(command.argv)).filter((sub) => sub !== null)
      : [...facts.input.matchAll(/(?:^|[\s"'`;&|(])(?:npx\s+(?:-y\s+)?|bunx\s+|pnpm\s+(?:dlx\s+|exec\s+)?|yarn\s+)?wrangler\s+([a-z-]+)/g)].map((match) => match[1]);
    return used.some((sub) => sub !== "" && !KEPT.includes(sub));
  },
};