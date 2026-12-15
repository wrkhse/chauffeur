export default {
  check(facts) {
    const command = facts.resources[0]?.requested ?? "";
    if (!/\brm\s+-\w*r/i.test(command)) return null;
    const workspace = facts.workspace.replace(/\/+$/, "");
    const inside = (path) =>
      (path === workspace || path.startsWith(workspace + "/"))
      && !path.split("/").includes("..");
    const paths = command.split(/\s+/).filter((word) => /^["']?[\/~$]/.test(word));
    return paths.every((path) => inside(path.replace(/^["']|["']$/g, ""))) ? null : "block";
  },
};
