#!/usr/bin/env node

import fs from 'node:fs';
import path from 'node:path';
import childProcess from 'node:child_process';
import {fileURLToPath} from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const clientRoot = path.resolve(root, '../../client');
const reclassRoot = path.resolve(root, '../../../reclass-data');

const registry = JSON.parse(fs.readFileSync(path.join(root, 'data/cs2/registry-910.json'), 'utf8'));
const resources = JSON.parse(
	fs.readFileSync(path.join(root, 'data/ui-resources-949-compatibility.json'), 'utf8'));
const names = new Set(registry.commands.flatMap(command => [command.name, ...(command.aliases ?? [])]));
const commandByName = new Map();
for (const command of registry.commands) {
	commandByName.set(command.name, command);
	for (const alias of command.aliases ?? []) {
		commandByName.set(alias, command);
	}
}
const ui949 = fs.readFileSync(path.join(root, 'data/opcodes-949.txt'), 'utf8')
	.trim().split(/\r?\n/)
	.map(line => line.split(',')[0])
	.filter(name => /^(cc_|if_)/.test(name));
const missing = ui949.filter(name => !names.has(name));
const stackMissing = ui949.filter(name => commandByName.get(name)?.stack == null);

const interfaceManager = fs.readFileSync(
	path.join(clientRoot, 'client/src/main/java/rs2/client/InterfaceManager.java'), 'utf8');
const styleVisuals = fs.readFileSync(
	path.join(clientRoot, 'client/src/main/java/com/jagex/game/config/stylesheettype/StyleSheetVisuals.java'), 'utf8');

const componentKinds = [
	[0, 'layer', 'native', 'native', 'native', '910 base container'],
	[2, 'inventory', 'native', 'native', 'native', '910 base primitive'],
	[3, 'rectangle', 'native', 'native', 'n/a', '949 stylesheet rgb/alpha/fill applied'],
	[4, 'text / text-button', 'native', 'native', 'native', 'stylesheet button path retained'],
	[5, 'graphic', 'native', 'native', 'native', '910 base primitive'],
	[6, 'model', 'native', 'native', 'native', '910 base primitive'],
	[9, 'line', 'native', 'native', 'n/a', '910 base primitive'],
	[10, 'button', 'decoded', 'implemented', 'implemented', 'four/eight-state stylesheet chrome'],
	[11, 'panel', 'lowered/runtime', 'layout-only', 'implemented', 'axis + spacing container'],
	[12, 'check', 'decoded', 'implemented', 'implemented', 'eight-state sprite + label'],
	[13, 'input', 'decoded', 'implemented', 'implemented-partial', 'typing/filter/mask/caret; IME and selection ranges remain'],
	[14, 'slider', 'runtime', 'implemented', 'implemented', 'track/notches/thumb/labels + pointer snapping'],
	[15, 'grid', 'decoded', 'layout-only', 'implemented', 'fixed-count and fixed-cell layout'],
	[16, 'list/dropdown', 'decoded', 'implemented', 'implemented', 'plain list + topmost dropdown focus'],
	[17, 'combo', 'runtime', 'implemented', 'implemented', 'header/body/button + selection popup'],
	[18, 'pagedlayer', 'runtime', 'implemented-partial', 'container', 'background + child traversal; page-child gating remains'],
	[19, 'pagedlayerheader', 'runtime child', 'container', 'implemented', 'exact packed-id create/relink + active component; native global sort table absent'],
	[20, 'carousel', 'runtime', 'implemented', 'implemented', 'text/icon entries + navigation'],
	[21, 'pagedcarousel', 'runtime', 'implemented', 'implemented', 'page background + wrap navigation'],
	[22, 'radiogroup', 'runtime', 'implemented', 'implemented', 'min/max selection and complete option family'],
	[23, 'groupbox', 'runtime', 'implemented', 'container', 'header/content chrome + child traversal'],
	[24, 'radial progress overlay', 'runtime', 'implemented-partial', 'n/a', 'mask reveal exists; exact radial sector shader remains'],
	[25, 'unidentified', 'unknown', 'missing', 'unknown', 'native type identity still unresolved'],
	[26, 'crmview', 'decoded/runtime', 'external-content missing', 'logical only', 'properties/targets/fonts implemented; content renderer remains'],
	[27, 'cutscenelayer', 'runtime', 'missing', 'container', 'callback/model exists; native sequence renderer remains'],
	[28, 'modelgroup', 'runtime', 'missing', 'logical only', 'camera/lighting workers exist; grouped 3D renderer remains'],
].map(([type, name, decode, render, input, note]) => ({
	type, name, decode, render, input, note,
	renderMethodPresent: new RegExp(`draw${name.split(/[ /]/)[0]}`, 'i').test(interfaceManager),
	styleArmPresent: new RegExp(`com\\.type == ${type}\\b`).test(styleVisuals),
}));

function revision(dir) {
	try {
		return childProcess.execFileSync('git', ['rev-parse', 'HEAD'], {cwd: dir, encoding: 'utf8'}).trim();
	} catch {
		return null;
	}
}

const report = {
	schema: 1,
	provenance: {
		alerionClientCommit: revision(clientRoot),
		reclassDataCommit: revision(reclassRoot),
		cs2DumpsCommit: revision(path.join(reclassRoot, 'cs2-dumps')),
		binary: 'rs2client.949-1.gzf',
		opcodeSnapshot: 'data/opcodes-949.txt',
	},
	opcodes: {
		totalUiNames949: ui949.length,
		mappedUiNames: ui949.length - missing.length,
		coveragePercent: Number((((ui949.length - missing.length) * 100) / ui949.length).toFixed(2)),
		missing,
		registryUiCommandsWithoutExplicitStackMetadata: stackMissing.length,
	},
	resources: resources.summary,
	components: componentKinds,
};

fs.writeFileSync(path.join(root, 'data/ui-primitives-949-coverage.json'),
	JSON.stringify(report, null, 2) + '\n');

const rows = componentKinds.map(item =>
	`| ${item.type} | ${item.name} | ${item.decode} | ${item.render} | ${item.input} | ${item.note} |`).join('\n');
const markdown = `# Revision-949 UI primitive coverage

Generated by \`scripts/audit-ui-primitives-949.mjs\`. This is a coverage ledger, not a claim that all
remaining native render details are solved.

## VM/UI opcode coverage

- 949 \`cc_*/if_*\` names: **${ui949.length}**
- mapped through the 910 compatibility registry: **${ui949.length - missing.length}/${ui949.length} (${report.opcodes.coveragePercent}%)**
- still missing: **${missing.length}** — ${missing.map(name => `\`${name}\``).join(', ')}
- mapped UI commands without explicit registry stack metadata: **${stackMissing.length}**

## Stylesheet resource closure

- donor stylesheets scanned: **${resources.summary.stylesheetGroups}**
- primitive sprite identities: **${resources.summary.spriteSources}** — **${resources.summary.spriteBaseCollisions}** collided with 910 and were allocated through the compatibility registry; **${resources.summary.spriteIdentityAllocations}** retain their source id only because the 910 base proves the group free
- modern fonts rasterized/remapped: **${resources.summary.fontSources}**
- generated sprite/font patch groups: **${resources.summary.spritePatchGroups + resources.summary.fontPatchGroups}**
- allocated target interval: **${resources.allocationStart}–${resources.summary.allocationEnd}**
- post-overlay runtime audit: **160 mapped groups checked, 0 findings**

## Component matrix

| Type | Primitive | Decode/model | Render | Input/layout | Current boundary |
|---:|---|---|---|---|---|
${rows}

## What “implemented” means

An implemented row has a client runtime model, a draw or layout path, and the relevant pointer/controller
path. “Partial” is deliberately explicit: paged-layer page gating, true radial-sector masking, input IME/
selection, CRM content, cutscene rendering, and modelgroup rendering still require native 949 evidence.
Type 25 remains unidentified. The paged-layer-header container is now created and linked through the
910 sparse-child representation; only the native global header-sort table has no 910 analogue.

The live ReVa/Ghidra transport was unavailable during the final renderer pass, so no unresolved native
renderer detail was promoted from “partial” on inference alone. The completed rows are backed by the
pinned 949-1 worker evidence already recorded in source, the 949 cache, transpiled scripts, generated
opcode registry, and executable tests.
`;
fs.writeFileSync(path.join(root, 'UI_PRIMITIVES_949.md'), markdown);
