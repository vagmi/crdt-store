import { type RouteConfig, index, layout, route } from "@react-router/dev/routes";

export default [
  // Pages share the shell: the left rail and its panels (documents, new, history).
  layout("routes/shell.tsx", [
    index("routes/home.tsx"),
    route("d/:docId", "routes/doc.tsx"),
    route("d/:docId/v/:seq", "routes/doc-version.tsx"),
  ]),
  // Resource routes used by the panels and the editor.
  route("docs", "routes/docs.ts"),
  route("d/:docId/token", "routes/doc-token.ts"),
  route("d/:docId/versions", "routes/doc-versions.ts"),
] satisfies RouteConfig;
