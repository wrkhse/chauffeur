export default {
  check(facts) {
    // ${IFS} works as a space in a shell, so it splits words here too.
    const command = (facts.resources[0]?.requested ?? "").replace(/\$\{?IFS\}?/g, " ");
    const words = command
      .split(/[\s;&|()]+/)
      .map((word) => word.replace(/^["']|["']$/g, ""))
      .filter(Boolean);
    const rm = words.some((word) => /(^|\/)rm$/.test(word));
    const recursive = words.some((word) => /^-[a-zA-Z]*[rR]/.test(word) || word === "--recursive");
    if (!rm || !recursive) return null;
    // A workspace of "" or "/" holds nothing: every absolute path is outside.
    const workspace = facts.workspace.replace(/\/+$/, "");
    const inside = (path) =>
      workspace !== ""
      && (path === workspace || path.startsWith(workspace + "/"))
      && !path.split("/").includes("..");
    const paths = words.filter((word) => /^[\/~$]/.test(word));
    return paths.every(inside) ? null : "block";
  },
};
