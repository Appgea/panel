import test from "node:test";
import assert from "node:assert/strict";
import { src } from "./load.mjs";

const { filterApps, formatPricing, formatFormCopy } = await src("features/fleet_studio_model.ts");

const SAMPLE = [
  {
    key: "payee",
    name: "Payee",
    path: "/apps/Payee",
    pricing: { tags: ["Subscription", "Trial"], prices: ["$4.99", "$29.99"], monetized: true },
    shots: [{ rel: "Payee/shot.png", label: "paywall" }],
    reference: "/apps/Payee/docs/art-direction/references.md",
    hasForms: true,
  },
  {
    key: "demo",
    name: "Demo Free",
    path: "/apps/Demo",
    pricing: { tags: [], prices: [], monetized: false },
    shots: [],
    reference: "",
    hasForms: false,
  },
];

test("filterApps filters by category and text query", () => {
  assert.equal(filterApps(SAMPLE, "all", "").length, 2);
  assert.deepEqual(filterApps(SAMPLE, "monetized", "").map((a) => a.key), ["payee"]);
  assert.deepEqual(filterApps(SAMPLE, "shots", "").map((a) => a.key), ["payee"]);
  assert.deepEqual(filterApps(SAMPLE, "forms", "").map((a) => a.key), ["payee"]);
  assert.deepEqual(filterApps(SAMPLE, "all", "$29.99").map((a) => a.key), ["payee"]);
});

test("formatPricing and formatFormCopy produce clean plain strings", () => {
  assert.equal(formatPricing(SAMPLE[0].pricing), "Subscription · Trial  —  $4.99 / $29.99");
  assert.equal(formatPricing(SAMPLE[1].pricing), "Free / no store prices scanned");
  assert.equal(
    formatFormCopy({ app: "Payee", rows: [{ store: "Google Play", field: "Deletion", value: "yes", source: "a.csv" }] }),
    "[Google Play] Deletion: yes",
  );
});
