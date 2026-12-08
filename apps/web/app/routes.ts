import { type RouteConfig, index, route } from "@react-router/dev/routes";

export default [
  index("routes/home.tsx"),
  route("d/:docId", "routes/doc.tsx"),
  route("d/:docId/token", "routes/doc-token.ts"),
  route("d/:docId/v/:seq", "routes/doc-version.tsx"),
] satisfies RouteConfig;
