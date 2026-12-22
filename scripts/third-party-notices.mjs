// Usage: node scripts/third-party-notices.mjs <out file> [target triple]
// Collects the licence notices of the Rust crates compiled into the app.
import { spawnSync } from "node:child_process";
import { readFile, readdir, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));

// The packages the app links, without build tools and test dependencies.
export function linkedPackages({ packages, resolve }, app = "traziel-gpui") {
  const byId = new Map(packages.map((pkg) => [pkg.id, pkg]));
  const nodes = new Map(resolve.nodes.map((node) => [node.id, node]));
  const pending = packages.filter((pkg) => pkg.name === app).map((p) => p.id);
  if (!pending.length) throw new Error(`${app} is not in the cargo metadata`);
  const seen = new Set(pending);
  while (pending.length) {
    for (const dep of nodes.get(pending.pop()).deps) {
      if (seen.has(dep.pkg) || !dep.dep_kinds.some((k) => k.kind === null))
        continue;
      seen.add(dep.pkg);
      pending.push(dep.pkg);
    }
  }
  return [...seen]
    .map((id) => byId.get(id))
    .filter((pkg) => pkg.source)
    .sort((a, b) =>
      `${a.name} ${a.version}`.localeCompare(`${b.name} ${b.version}`),
    );
}

export async function thirdPartyNotices(file, target) {
  const result = spawnSync(
    "cargo",
    [
      "metadata",
      "--locked",
      "--format-version=1",
      "--manifest-path=crates/traziel-gpui/Cargo.toml",
      ...(target ? [`--filter-platform=${target}`] : []),
    ],
    {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 256 * 1024 * 1024,
      stdio: ["ignore", "pipe", "inherit"],
    },
  );
  if (result.error) throw result.error;
  if (result.status !== 0)
    throw new Error(`cargo metadata failed (${result.status})`);
  // Many crates carry the same text: print it once, under all their names.
  const texts = new Map();
  for (const pkg of linkedPackages(JSON.parse(result.stdout))) {
    const folder = dirname(pkg.manifest_path);
    const files = (await readdir(folder, { withFileTypes: true }))
      .filter(
        (entry) =>
          entry.isFile() &&
          /^(licen[cs]e|copying|copyright|notice|unlicense)/i.test(entry.name),
      )
      .map((entry) => entry.name)
      .sort();
    const text = files.length
      ? (
          await Promise.all(
            files.map((name) => readFile(join(folder, name), "utf8")),
          )
        )
          .map((part) => part.trim())
          .join("\n\n")
      : `No licence file in the published crate. Authors: ${pkg.authors.join(", ") || "not stated"}`;
    const title = `${pkg.name} ${pkg.version} (${pkg.license ?? "see text"}) ${pkg.repository ?? ""}`;
    texts.set(text, [...(texts.get(text) ?? []), title.trim()]);
  }
  await writeFile(
    file,
    [...texts]
      .map(([text, names]) => `${names.join("\n")}\n\n${text}\n`)
      .join(`\n${"-".repeat(72)}\n\n`),
  );
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  const [file, target] = process.argv.slice(2);
  if (!file)
    throw new Error("Usage: third-party-notices.mjs <out file> [target]");
  await thirdPartyNotices(file, target);
}
