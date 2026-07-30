#!/usr/bin/env bun

import fs from "node:fs";
import path from "node:path";
import {fileURLToPath} from "node:url";

import Js5 from "../../../server/out/jagex/js5/Js5.js";

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const toolRoot = path.resolve(scriptDir, "..");
const repoRoot = path.resolve(toolRoot, "../..");
const serverRoot = path.join(repoRoot, "server");
const runtimePackRoot = path.join(serverRoot, "data/pack-910-base-948-overlay");
const basePackRoot = path.join(runtimePackRoot, "pack-910-base");
const patchRoot = path.join(serverRoot, "cache-patches/ui-primitives-949/groups");
const registry = JSON.parse(
    fs.readFileSync(path.join(toolRoot, "data/ui-resources-949-compatibility.json"), "utf8")
);

const runtimeSprites = await Js5.load(path.join(runtimePackRoot, "client.sprites.js5"), true);
const runtimeMetrics = await Js5.load(path.join(runtimePackRoot, "client.fontmetrics.js5"), true);
const baseSprites = await Js5.load(path.join(basePackRoot, "client.sprites.js5"), false);
const baseMetrics = await Js5.load(path.join(basePackRoot, "client.fontmetrics.js5"), false);

const findings = [];
for (const row of registry.spriteMappings) {
    if (!runtimeSprites.isGroupValid(row.target910)) {
        findings.push(`runtime sprites missing target ${row.target910} for source ${row.source949}`);
    }
    if (row.target910 === row.source949 && baseSprites.isGroupValid(row.source949)) {
        findings.push(`identity sprite ${row.source949} collides with the 910 base`);
    }
    if (row.target910 !== row.source949 && !baseSprites.isGroupValid(row.source949)) {
        findings.push(`sprite ${row.source949} was remapped without a base collision`);
    }
    if (baseSprites.isGroupValid(row.target910)) {
        findings.push(`sprite target ${row.target910} collides with the 910 base`);
    }
    if (row.patchRequired) {
        const group = path.join(patchRoot, "sprites", `${row.target910}.dat`);
        if (!fs.existsSync(group)) {
            findings.push(`generated sprite patch is missing: ${group}`);
        }
    }
}

for (const row of registry.fontMappings) {
    if (!runtimeSprites.isGroupValid(row.target910)) {
        findings.push(`runtime font atlas missing target ${row.target910} for source ${row.source949}`);
    }
    if (!runtimeMetrics.isGroupValid(row.target910)) {
        findings.push(`runtime font metrics missing target ${row.target910} for source ${row.source949}`);
    }
    if (baseSprites.isGroupValid(row.target910) || baseMetrics.isGroupValid(row.target910)) {
        findings.push(`font target ${row.target910} collides with the 910 base`);
    }
    for (const archive of ["sprites", "fontmetrics"]) {
        const group = path.join(patchRoot, archive, `${row.target910}.dat`);
        if (!fs.existsSync(group)) {
            findings.push(`generated font patch is missing: ${group}`);
        }
    }
}

const result = {
    schema: "alerion.ui-resource-audit",
    version: 1,
    runtimePackRoot,
    spriteMappings: registry.spriteMappings.length,
    remappedSprites: registry.spriteMappings.filter(row => row.target910 !== row.source949).length,
    fontMappings: registry.fontMappings.length,
    checkedRuntimeGroups: registry.spriteMappings.length + registry.fontMappings.length * 2,
    findings
};
process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
if (findings.length !== 0) {
    process.exitCode = 1;
}
