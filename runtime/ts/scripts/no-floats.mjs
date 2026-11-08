// No floats for money, anywhere (CLAUDE.md rule 6, ADR-0034). A `number` is only ever a small
// integer here, so these constructs have no business in the runtime's sources.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

const banned = [
  [/\bparseFloat\b/, "parseFloat"],
  [/\.toFixed\(/, "toFixed"],
  [/\.toPrecision\(/, "toPrecision"],
  [/\bMath\.(round|floor|ceil|trunc|pow|sqrt)\b/, "Math rounding"],
  [/(?<![\w."'`])\d+\.\d+(?![\w])/, "a decimal literal"],
];

/** The code of a line, without comments and string contents. */
function code(line) {
  return line
    .replace(/\/\/.*$/, "")
    .replace(/"(?:[^"\\]|\\.)*"/g, '""')
    .replace(/'(?:[^'\\]|\\.)*'/g, "''")
    .replace(/`(?:[^`\\]|\\.)*`/g, "``");
}

function files(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : path.endsWith(".ts") ? [path] : [];
  });
}

let found = 0;
for (const file of files("src")) {
  let inBlock = false;
  readFileSync(file, "utf8")
    .split("\n")
    .forEach((line, i) => {
      if (inBlock || line.trim().startsWith("/*") || line.trim().startsWith("*")) {
        inBlock = !line.includes("*/");
        return;
      }
      const text = code(line);
      for (const [pattern, what] of banned) {
        if (pattern.test(text)) {
          console.error(`${file}:${i + 1}: ${what} is not allowed: ${line.trim()}`);
          found += 1;
        }
      }
    });
}
if (found > 0) {
  process.exit(1);
}
console.log("no floats");
