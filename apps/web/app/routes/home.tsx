import { Form, useNavigation } from "react-router";
import type { Route } from "./+types/home";

export function meta(_: Route.MetaArgs) {
  return [{ title: "crdt-store" }];
}

export default function Home() {
  const busy = useNavigation().state !== "idle";
  return (
    <div className="flex min-h-screen items-center justify-center px-6">
      <div className="max-w-md text-center">
        <h1 className="font-display text-5xl font-bold tracking-tight">A quiet place to write.</h1>
        <p className="mt-4 text-muted">
          Documents sync live between everyone who opens them, and every edit is saved the moment
          it is acknowledged.
        </p>
        <Form method="post" action="/docs" className="mt-10">
          <input type="hidden" name="intent" value="create" />
          <button
            type="submit"
            disabled={busy}
            className="rounded-full bg-ink px-6 py-2.5 text-sm font-semibold text-paper transition-opacity hover:opacity-90 disabled:opacity-50"
          >
            Start writing
          </button>
        </Form>
        <p className="mt-6 text-xs text-faint">Your documents are in the rail on the left.</p>
      </div>
    </div>
  );
}
