// The detail fields each project type has.
import { customOf, splitKey } from '../types';

type FieldDef = { key: string; label: string; multiline?: boolean; options?: string[]; placeholder?: string };
const MODULES: Record<string, { title: string; fields: FieldDef[] }> = {
  software: { title: 'Software details', fields: [
    { key: 'repoUrl', label: 'Repository URL' }, { key: 'language', label: 'Languages / runtime' },
    { key: 'buildInstructions', label: 'Build instructions', multiline: true }, { key: 'dependencies', label: 'Dependencies', multiline: true },
    { key: 'releaseHistory', label: 'Release history', multiline: true, placeholder: 'v1.2 (2026-08-01): …' },
  ] },
  game: { title: 'Game details', fields: [
    { key: 'engine', label: 'Engine', placeholder: 'Unity' }, { key: 'engineVersion', label: 'Engine version', placeholder: '6000.0.x' },
    { key: 'platforms', label: 'Target platforms' }, { key: 'renderPipeline', label: 'Render pipeline' },
    { key: 'sceneNotes', label: 'Scenes & key scripts', multiline: true }, { key: 'buildNotes', label: 'Build notes', multiline: true },
    { key: 'playtestNotes', label: 'Playtesting notes', multiline: true },
  ] },
  '3d-printing': { title: 'Print details', fields: [
    { key: 'printStatus', label: 'Print status', options: ['', 'IDEA', 'MODELED', 'SOURCE_ONLY', 'SLICED_UNTESTED', 'TEST_FIT_PASSED', 'REPRINT_READY', 'NEEDS_WORK', 'FAILED_PRINT', 'ARCHIVED'] },
    { key: 'material', label: 'Material', placeholder: 'PLA' }, { key: 'filamentColor', label: 'Filament color(s)' },
    { key: 'filamentGrams', label: 'Filament (g)' }, { key: 'printTime', label: 'Print time', placeholder: '5h 30m' },
    { key: 'printer', label: 'Printer' }, { key: 'nozzle', label: 'Nozzle' }, { key: 'layerHeight', label: 'Layer height' },
    { key: 'slicer', label: 'Slicer' }, { key: 'slicerProfile', label: 'Slicer profile' }, { key: 'dimensions', label: 'Dimensions (mm)' },
    { key: 'fitsContains', label: 'Fits / contains' },
    { key: 'assemblyNotes', label: 'Assembly notes', multiline: true }, { key: 'finishingNotes', label: 'Finishing instructions', multiline: true },
  ] },
  addon: { title: 'Addon / mod details', fields: [
    { key: 'game', label: 'Game', placeholder: 'Which game it is for' }, { key: 'client', label: 'Game version / client' },
    { key: 'addonVersion', label: 'Version' }, { key: 'pageUrl', label: 'Download / project page' },
    { key: 'installPath', label: 'Where it goes in the game' },
    { key: 'requirements', label: 'What it needs to run', multiline: true }, { key: 'releaseNotes', label: 'Release notes', multiline: true },
  ] },
  'addon:wow': { title: 'WoW addon details', fields: [
    { key: 'game', label: 'Game / flavor', placeholder: 'World of Warcraft (Retail)' }, { key: 'interface', label: 'Interface version', placeholder: '110205' },
    { key: 'addonVersion', label: 'Version' }, { key: 'pageUrl', label: 'CurseForge / Wago / GitHub page' },
    { key: 'savedVariables', label: 'Saved variables', placeholder: 'MyAddonDB' },
    { key: 'dependencies', label: 'Libraries it needs', multiline: true, placeholder: 'LibStub, AceAddon-3.0, …' },
    { key: 'releaseNotes', label: 'Release notes', multiline: true },
  ] },
  'addon:iw4x': { title: 'IW4X mod details', fields: [
    { key: 'client', label: 'IW4X client build', placeholder: 'r4432' },
    { key: 'modKind', label: 'Kind of mod', options: ['', 'Mod (mods folder)', 'Raw scripts', 'Menu / UI', 'Map', 'Other'] },
    { key: 'installPath', label: 'Folder in the game', placeholder: 'mods\\omen' },
    { key: 'entryPoint', label: 'Entry point script', placeholder: 'scripts/mp/_load.gsc' },
    { key: 'gameModes', label: 'Game modes', placeholder: 'S&D, FFA' },
    { key: 'whoNeedsIt', label: 'Who needs it', options: ['', 'Host only', 'Everyone in the lobby', 'Dedicated server'] },
    { key: 'addonVersion', label: 'Version' }, { key: 'pageUrl', label: 'Download / project page' },
    { key: 'dvars', label: 'Dvars / server config', multiline: true, placeholder: 'set omen_instashoot 1' },
    { key: 'requirements', label: 'What it needs to run', multiline: true, placeholder: 'Attach DLLs and other files under Dependencies so Deploy and Launch put them in place' },
    { key: 'releaseNotes', label: 'Release notes', multiline: true },
  ] },
  video: { title: 'Video details', fields: [
    { key: 'editor', label: 'Editor', placeholder: 'Vegas Pro 21' }, { key: 'resolution', label: 'Resolution / frame rate', placeholder: '1920×1080 @ 60' },
    { key: 'length', label: 'Length' }, { key: 'published', label: 'Published at (URL)' },
    { key: 'mediaLocation', label: 'Where the source footage lives', placeholder: 'E:\\Recordings\\2026-10', multiline: true },
    { key: 'plugins', label: 'Plugins & effects used', multiline: true }, { key: 'exportSettings', label: 'Export settings', multiline: true },
  ] },
  motion: { title: 'Motion details', fields: [
    { key: 'software', label: 'Software', placeholder: 'After Effects 2025, Cinema 4D 2025' }, { key: 'resolution', label: 'Resolution / frame rate' },
    { key: 'length', label: 'Length' }, { key: 'renderer', label: 'Renderer', placeholder: 'Redshift' },
    { key: 'plugins', label: 'Plugins, presets & fonts needed to reopen', multiline: true }, { key: 'renderSettings', label: 'Render settings', multiline: true },
    { key: 'assetsLocation', label: 'Where outside assets live', multiline: true },
  ] },
  design: { title: 'Design details', fields: [
    { key: 'software', label: 'Software', placeholder: 'Photoshop 2025' }, { key: 'canvas', label: 'Canvas size', placeholder: '1280×720 px' },
    { key: 'colorMode', label: 'Colour mode', options: ['', 'RGB', 'CMYK', 'Grayscale'] }, { key: 'client', label: 'For / client' },
    { key: 'fonts', label: 'Fonts used', multiline: true }, { key: 'exports', label: 'Export sizes & formats', multiline: true },
  ] },
  '3d-art': { title: '3D art details', fields: [
    { key: 'software', label: 'Software', placeholder: 'Blender 4.4' }, { key: 'renderer', label: 'Renderer', placeholder: 'Cycles' },
    { key: 'polycount', label: 'Poly count' }, { key: 'output', label: 'Output', placeholder: 'Turntable, game asset, print…' },
    { key: 'addons', label: 'Add-ons & plugins needed to reopen', multiline: true }, { key: 'textures', label: 'Where textures & HDRIs live', multiline: true },
  ] },
  cad: { title: 'CAD details', fields: [
    { key: 'software', label: 'Software', placeholder: 'Fusion' }, { key: 'units', label: 'Units', options: ['', 'mm', 'cm', 'in'] },
    { key: 'revision', label: 'Revision' }, { key: 'material', label: 'Material' },
    { key: 'manufacturing', label: 'Manufacturing method', placeholder: '3D print, CNC, laser…' }, { key: 'tolerances', label: 'Tolerances & fits', multiline: true },
    { key: 'parameters', label: 'Key parameters / dimensions', multiline: true },
  ] },
  electronics: { title: 'Electronics details', fields: [
    { key: 'board', label: 'Board / PCB' }, { key: 'mcu', label: 'MCU' }, { key: 'firmware', label: 'Firmware' },
    { key: 'bom', label: 'Bill of materials', multiline: true }, { key: 'wiringNotes', label: 'Wiring / pinout notes', multiline: true },
  ] },
};

/** Detail fields for a type key ("addon:iw4x", a custom type, or a plain category). */
export function moduleFor(key: string): { title: string; fields: FieldDef[] } | undefined {
  const c = customOf(key);
  if (c) return { title: `${c.name} details`, fields: c.fields.map((f) => ({ key: f.key, label: f.label, multiline: f.multiline })) };
  if (MODULES[key]) return MODULES[key];
  // subtypes without their own fields ("Other game mod") use their type's
  return MODULES[splitKey(key).category];
}
