import { expect, test } from "bun:test"
import { codeModeNamespaces, reachableCodeMode } from "../src/code-mode.js"
import type { HostTool } from "../src/host.js"

type Tool = { readonly id: string; readonly description: string; readonly options?: { readonly codemode?: boolean; readonly namespace?: string } }

function tools(list: ReadonlyArray<Tool>): ReadonlyArray<HostTool> {
  // SAFETY: codeModeNamespaces reads only each tool's id, description, and options.
  return list as ReadonlyArray<HostTool>
}

const catalog = tools([
  { id: "read", description: "Read a file", options: { codemode: false } },
  { id: "browser_open", description: "Open a browser tab", options: { namespace: "browser.tabs" } },
  { id: "browser_type", description: "Type text into the page", options: { namespace: "browser.tabs" } },
  { id: "jira_issue", description: "Read a Jira issue" },
  { id: "native_hidden", description: "Native tool", options: { codemode: false } },
])

test("namespaces group every tool not sent directly and rank the request's matches first", () => {
  const namespaces = codeModeNamespaces(catalog, "type into the page")

  expect(namespaces.map((namespace) => [namespace.name, namespace.size])).toEqual([["browser", 2], ["jira", 1]])
  expect(namespaces[0]?.tools.map((tool) => tool.id)).toEqual(["browser_type", "browser_open"])
})

test("whole-action denial follows rule precedence and preserves resource-scoped exceptions", () => {
  const rules = [
    { action: "browser_*", resource: "*", effect: "deny" as const },
    { action: "browser_open", resource: "safe", effect: "ask" as const },
    { action: "jira_*", resource: "*", effect: "deny" as const },
    { action: "jira_issue", resource: "*", effect: "allow" as const },
  ]

  expect(reachableCodeMode(catalog, rules).map((tool) => tool.id)).toEqual(["read", "browser_open", "jira_issue", "native_hidden"])
  expect(reachableCodeMode(catalog, [...rules, { action: "execute", resource: "*", effect: "deny" }])).toEqual([])
})
