export default {
  check(facts) {
    // Every resource, with ${IFS} as a space and backslashes dropped, as the
    // shell reads them.
    const command = facts.resources
      .map((resource) => resource.requested)
      .join(" ; ")
      .replace(/\$\{?IFS\}?/g, " ")
      .replace(/\\/g, "");
    const words = command
      .split(/[\s;&|()]+/)
      // The shell drops every quote, so r''m and -""rf read as rm and -rf.
      .map((word) => word.replace(/["']/g, ""))
      .filter(Boolean);
    const rm = words.some((word) => /(^|\/)rm$/.test(word));
    // -r, -R, -fr, or --recursive shortened as far as --r.
    const recursive = words.some(
      (word) => /^-[a-zA-Z]*[rR]/.test(word) || (word.length > 2 && "--recursive".startsWith(word)),
    );
    if (!rm || !recursive) return null;
    // A workspace of "" or "/" holds nothing: every absolute path is outside.
    const workspace = facts.workspace.replace(/\/+$/, "");
    const inside = (path) =>
      workspace !== "" && (path === workspace || path.startsWith(workspace + "/"));
    // A .. anywhere may leave the workspace, relative or not.
    if (words.some((word) => word.split("/").includes(".."))) return "block";
    const paths = words.filter((word) => /^[\/~$]/.test(word));
    return paths.every(inside) ? null : "block";
  },
};
