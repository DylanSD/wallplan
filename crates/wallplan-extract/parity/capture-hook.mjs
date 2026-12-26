// Node load hook: wraps Floorplan's extract() so every call made while the JS tests run is appended to
// $CAPTURE (NDJSON: {src, lang, path}). Used to build the parity corpus from Floorplan's own test inputs.
import { register } from 'node:module';
register(new URL('./capture-loader.mjs', import.meta.url));
