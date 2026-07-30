#!/usr/bin/env bun

import {spawnSync} from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import {fileURLToPath} from "node:url";

import Js5 from "../../../server/out/jagex/js5/Js5.js";
import Js5Index from "../../../server/out/jagex/js5/index/Js5Index.js";
import {stripGroupVersion} from "../../../server/out/lostcity/tools/js5pack/rawGroup.js";

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const toolRoot = path.resolve(scriptDir, "..");
const repoRoot = path.resolve(toolRoot, "../..");
const clientRoot = path.join(repoRoot, "client");
const serverRoot = path.join(repoRoot, "server");
const reclassRoot = path.resolve(repoRoot, "../reclass-data");
const donorRawRoot = path.join(repoRoot, "cache/rs3-cache/949-all/raw-flat");
const runtimePackRoot = path.join(serverRoot, "data/pack-910-base-948-overlay");
const basePackRoot = path.join(runtimePackRoot, "pack-910-base");
const patchRoot = path.join(serverRoot, "cache-patches/ui-primitives-949");
const rasterSourceRoot = path.join(patchRoot, "raster-source");
const generatedGroupsRoot = path.join(patchRoot, "groups");
const allocationStart = 61000;
// Already supplied by the pre-existing Ritual overlay. Keeping this explicit makes
// generation independent of whether the output pack has already been rebuilt.
const existingOverlaySpriteGroups = new Set([
    15377,
    15385,
    15447,
    15458,
    15460,
    15503,
    32369
]);

const spriteProperties = [
    "button.sprite",
    "check.sprite",
    "radio.button.sprite",
    "input.sprite",
    "slider.notch.sprite",
    "slider.thumb.sprite",
    "slider.track.sprite",
    "combo.header.sprite",
    "combo.body.sprite",
    "combo.button.sprite",
    "list.button.sprite",
    "list.header.sprite",
    "list.body.sprite",
    "carousel.button.sprite",
    "carousel.background.sprite",
    "pagedcarousel.button.sprite",
    "pagedcarousel.background.sprite",
    "pagedcarousel.entrybackground.sprite",
    "pagedlayer.background.sprite",
    "radialprogressoverlay.mask.sprite",
    "groupbox.content.background.sprite",
    "groupbox.header.background.sprite"
];

const fontProperties = [
    "button.text.font",
    "check.text.font",
    "radio.text.font",
    "input.text.font",
    "slider.text.font",
    "combo.text.font",
    "list.text.font",
    "carousel.text.font",
    "groupbox.header.text.font"
];

const existingFontSources = new Map([
    [26, path.join(serverRoot, "cache-patches/relic-system-948/fonts/groups")],
    [28, path.join(serverRoot, "cache-patches/relic-system-948/fonts/groups")],
    [56, path.join(serverRoot, "cache-patches/relic-system-948/fonts/groups")],
    [57, path.join(serverRoot, "cache-patches/relic-system-948/fonts/groups")],
    [58, path.join(serverRoot, "cache-patches/ritual-pedestal-948/fonts/groups")],
    [60, path.join(rasterSourceRoot, "groups")],
    [177, path.join(rasterSourceRoot, "groups")],
    [209, path.join(rasterSourceRoot, "groups")],
    [272, path.join(rasterSourceRoot, "groups")],
    [277, path.join(rasterSourceRoot, "groups")]
]);

function javaHash(text) {
    let hash = 0;
    for (let index = 0; index < text.length; index++) {
        hash = (Math.imul(hash, 31) + text.charCodeAt(index)) | 0;
    }
    return hash;
}

function gitCommit(root) {
    const result = spawnSync("git", ["rev-parse", "HEAD"], {cwd: root, encoding: "utf8"});
    if (result.status !== 0) {
        throw new Error(`git rev-parse failed in ${root}: ${result.stderr}`);
    }
    return result.stdout.trim();
}

function ensureFile(file) {
    if (!fs.existsSync(file)) {
        throw new Error(`Required input is missing: ${file}`);
    }
}

function presentGroupIds(js5) {
    return new Set(Array.from(js5.index.groupIds.subarray(0, js5.index.size)));
}

function writeJson(file, value) {
    fs.mkdirSync(path.dirname(file), {recursive: true});
    fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

function copySingleFileGroup(source, targetDir, targetId) {
    ensureFile(source);
    fs.mkdirSync(targetDir, {recursive: true});
    fs.copyFileSync(source, path.join(targetDir, `${targetId}.dat`));
    writeJson(path.join(targetDir, `${targetId}.metadata.json`), {
        groupSize: 1,
        groupCapacity: 1,
        fileIds: null
    });
}

const propertyKinds = new Map([
    ...spriteProperties.map(name => [javaHash(name), "sprite"]),
    ...fontProperties.map(name => [javaHash(name), "font"])
]);
const registryPath = path.join(toolRoot, "data/ui-resources-949-compatibility.json");

const donorStylesIndex = await Js5Index.from(
    new Uint8Array(fs.readFileSync(path.join(donorRawRoot, "255/60.dat")))
);
const donorSpritesIndex = await Js5Index.from(
    new Uint8Array(fs.readFileSync(path.join(donorRawRoot, "255/8.dat")))
);
const baseSprites = await Js5.load(path.join(basePackRoot, "client.sprites.js5"), false);
const baseFontMetrics = await Js5.load(path.join(basePackRoot, "client.fontmetrics.js5"), false);
const runtimeSprites = await Js5.load(path.join(runtimePackRoot, "client.sprites.js5"), true);
const runtimeFontMetrics = await Js5.load(path.join(runtimePackRoot, "client.fontmetrics.js5"), true);

const spriteSources = new Set();
const fontSources = new Set();
for (const groupId of donorStylesIndex.groupIds.subarray(0, donorStylesIndex.size)) {
    const rawPath = path.join(donorRawRoot, "60", `${groupId}.dat`);
    ensureFile(rawPath);
    const raw = new Uint8Array(fs.readFileSync(rawPath));
    const payload = await Js5.decompress(stripGroupVersion(raw));
    if (payload.length < 4) {
        throw new Error(`Stylesheet ${groupId} is truncated.`);
    }
    const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
    let offset = 2;
    const count = view.getUint16(offset);
    offset += 2;
    for (let index = 0; index < count; index++) {
        if (offset + 9 > payload.length) {
            throw new Error(`Stylesheet ${groupId} property ${index} is truncated.`);
        }
        const method = view.getUint8(offset);
        const hash = view.getInt32(offset + 1);
        const value = view.getInt32(offset + 5);
        offset += 9;
        if (method !== 0) {
            continue;
        }
        const kind = propertyKinds.get(hash);
        if (kind === "sprite") {
            spriteSources.add(value);
        } else if (kind === "font") {
            fontSources.add(value);
        }
    }
}

const occupied = new Set([
    ...presentGroupIds(runtimeSprites),
    ...presentGroupIds(runtimeFontMetrics)
]);
if (fs.existsSync(registryPath)) {
    const previous = JSON.parse(fs.readFileSync(registryPath, "utf8"));
    for (const row of [...(previous.spriteMappings ?? []), ...(previous.fontMappings ?? [])]) {
        occupied.delete(row.target910);
    }
}
let nextAllocation = allocationStart;
function allocate() {
    while (occupied.has(nextAllocation)) {
        nextAllocation++;
    }
    const allocated = nextAllocation++;
    occupied.add(allocated);
    return allocated;
}

const spriteMappings = [...spriteSources].sort((left, right) => left - right).map(source949 => {
    if ((donorSpritesIndex.groupSizes?.[source949] ?? 0) !== 1
            || (donorSpritesIndex.groupCapacities?.[source949] ?? 0) !== 1) {
        throw new Error(`UI sprite ${source949} is not a one-file group.`);
    }
    const baseCollision = baseSprites.isGroupValid(source949);
    const target910 = baseCollision ? allocate() : source949;
    return {
        source949,
        target910,
        allocation: baseCollision ? "allocated-base-collision" : "identity-proven-free",
        patchRequired: target910 !== source949 || !existingOverlaySpriteGroups.has(source949)
    };
});

const fontMappings = [...fontSources].sort((left, right) => left - right).map(source949 => ({
    source949,
    target910: allocate(),
    allocation: "allocated-bitmap-font",
    sourceBaseSpriteCollision: baseSprites.isGroupValid(source949),
    sourceBaseMetricsCollision: baseFontMetrics.isGroupValid(source949),
    patchRequired: true
}));

for (const font of fontMappings) {
    if (!existingFontSources.has(font.source949)) {
        throw new Error(
            `Font ${font.source949} has no raster source. Run font rasterize and register its groups.`
        );
    }
}

fs.rmSync(generatedGroupsRoot, {recursive: true, force: true});
for (const mapping of spriteMappings) {
    if (!mapping.patchRequired) {
        continue;
    }
    copySingleFileGroup(
        path.join(donorRawRoot, "8", `${mapping.source949}.dat`),
        path.join(generatedGroupsRoot, "sprites"),
        mapping.target910
    );
}
for (const mapping of fontMappings) {
    const sourceRoot = existingFontSources.get(mapping.source949);
    for (const archive of ["sprites", "fontmetrics"]) {
        copySingleFileGroup(
            path.join(sourceRoot, archive, `${mapping.source949}.dat`),
            path.join(generatedGroupsRoot, archive),
            mapping.target910
        );
    }
}

const provenance = {
    clientCommit: gitCommit(clientRoot),
    reclassDataCommit: gitCommit(reclassRoot),
    cs2DumpsCommit: gitCommit(path.join(reclassRoot, "cs2-dumps")),
    cacheRevision: 949,
    binary: "rs2client.949-1.gzf",
    cacheFingerprint: JSON.parse(
        fs.readFileSync(path.join(repoRoot, "cache/rs3-cache/949-all/.rs3-cache-manifest.json"), "utf8")
    ).cache_fingerprint,
    donorRawRoot,
    basePackRoot,
    runtimePackRoot
};

const registry = {
    schema: "alerion.ui-resource-compatibility",
    version: 1,
    provenance,
    allocationStart,
    properties: {
        sprite: spriteProperties.map(name => ({name, hash: javaHash(name)})),
        font: fontProperties.map(name => ({name, hash: javaHash(name)}))
    },
    spriteMappings,
    fontMappings,
    summary: {
        stylesheetGroups: donorStylesIndex.size,
        spriteSources: spriteMappings.length,
        spriteBaseCollisions: spriteMappings.filter(row => row.target910 !== row.source949).length,
        spriteIdentityAllocations: spriteMappings.filter(row => row.target910 === row.source949).length,
        spritePatchGroups: spriteMappings.filter(row => row.patchRequired).length,
        fontSources: fontMappings.length,
        fontPatchGroups: fontMappings.length * 2,
        allocationEnd: nextAllocation - 1
    }
};
writeJson(registryPath, registry);

function javaInt(value) {
    return value < 0 ? String(value) : `0x${(value >>> 0).toString(16).toUpperCase()}`;
}

function javaPropertySwitch(values) {
    return values.map(value => `\t\tcase ${javaInt(value)}:`).join("\n");
}

function javaMappingSwitch(rows) {
    return rows
        .filter(row => row.source949 !== row.target910)
        .map(row => `\t\tcase ${row.source949}:\n\t\t\treturn ${row.target910};`)
        .join("\n");
}

const javaSource = `package com.jagex.game.config.stylesheettype;

/**
 * Generated revision-949 UI stylesheet resource compatibility registry.
 *
 * <p>Source numeric ids are never assumed compatible with revision 910. Sprite ids
 * are preserved only when the base sprite archive proves the group absent; collisions
 * and every modern font are allocated above the existing runtime pack range.
 *
 * <p>Generated by {@code scripts/generate-ui-resources-949.mjs}. Do not edit by hand.
 */
public final class UiResourceCompatibility {

\tprivate UiResourceCompatibility() {
\t}

\tpublic static int rewrite(int propertyHash, int sourceId) {
\t\tif (isSpriteProperty(propertyHash)) {
\t\t\treturn rewriteSprite(sourceId);
\t\t}
\t\tif (isFontProperty(propertyHash)) {
\t\t\treturn rewriteFont(sourceId);
\t\t}
\t\treturn sourceId;
\t}

\tprivate static boolean isSpriteProperty(int hash) {
\t\tswitch (hash) {
${javaPropertySwitch(spriteProperties.map(javaHash))}
\t\t\treturn true;
\t\tdefault:
\t\t\treturn false;
\t\t}
\t}

\tprivate static boolean isFontProperty(int hash) {
\t\tswitch (hash) {
${javaPropertySwitch(fontProperties.map(javaHash))}
\t\t\treturn true;
\t\tdefault:
\t\t\treturn false;
\t\t}
\t}

\tprivate static int rewriteSprite(int sourceId) {
\t\tswitch (sourceId) {
${javaMappingSwitch(spriteMappings)}
\t\tdefault:
\t\t\treturn sourceId;
\t\t}
\t}

\tprivate static int rewriteFont(int sourceId) {
\t\tswitch (sourceId) {
${javaMappingSwitch(fontMappings)}
\t\tdefault:
\t\t\treturn sourceId;
\t\t}
\t}
}
`;
const javaPath = path.join(
    clientRoot,
    "client/src/main/java/com/jagex/game/config/stylesheettype/UiResourceCompatibility.java"
);
fs.mkdirSync(path.dirname(javaPath), {recursive: true});
fs.writeFileSync(javaPath, javaSource);

const tsSource = `/**
 * Generated from tools/rs3-cache-rs/data/ui-resources-949-compatibility.json.
 * Do not edit by hand.
 */
export const UI_PRIMITIVE_949_SPRITE_GROUPS = ${JSON.stringify(
    spriteMappings.filter(row => row.patchRequired),
    null,
    4
)} as const;

export const UI_PRIMITIVE_949_FONT_GROUPS = ${JSON.stringify(fontMappings, null, 4)} as const;
`;
const tsPath = path.join(
    serverRoot,
    "src/lostcity/tools/cacheoverlay/UiPrimitiveResources949.generated.ts"
);
fs.writeFileSync(tsPath, tsSource);

process.stdout.write(
    `UI resources: ${registry.summary.spriteSources} sprites `
        + `(${registry.summary.spriteBaseCollisions} remapped), `
        + `${registry.summary.fontSources} fonts remapped, `
        + `targets through ${registry.summary.allocationEnd}.\n`
);
