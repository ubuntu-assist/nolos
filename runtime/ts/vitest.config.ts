import { fileURLToPath } from "node:url";

import { defineConfig } from "vitest/config";

// Generated code imports `@nolos/runtime`; in this package that is the sources (ADR-0036).
export default defineConfig({
  resolve: {
    alias: { "@nolos/runtime": fileURLToPath(new URL("./src/index.ts", import.meta.url)) },
  },
});
