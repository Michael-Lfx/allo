import {resolve} from "node:path";
import {build} from "vite";

// Separate browser artifact. Keep the desktop entry locked, and supply the
// simulated port from the browser runner, never from the compiled bundle.
const root=resolve("frontend/assistant-web");
await build({root,build:{
  outDir:resolve(".scratch/workspace-preview"),
  emptyOutDir:true,
  cssCodeSplit:false,
  assetsInlineLimit:0,
  rollupOptions:{
    preserveEntrySignatures:"strict",
    input:{index:resolve(root,"index.html"),workspace:resolve(root,"src/mount.tsx")},
  },
}});
