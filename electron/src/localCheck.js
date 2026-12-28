// Desktop-only checks. The control document and each untrusted page have
// distinct sandboxed, non-persistent partitions. No page has an IPC bridge.
import { randomUUID } from "node:crypto";
import { fileURLToPath } from "node:url";
import { BrowserWindow } from "electron";
import { inspectBox, permittedResource, validateCheck } from "./checkSpec.js";

/** @typedef {import("./checkSpec.js").CheckInput} CheckInput */
/** @typedef {{role?: {value?:string}, name?: {value?:string}, ignored?: boolean, backendDOMNodeId?: number}} AXNode */
/** @typedef {{label:string, passed:boolean, detail:string, image?:string}} Measurement */

function preferences() {
  return { sandbox: true, contextIsolation: true, nodeIntegration: false, webSecurity: true,
    backgroundThrottling: false, partition: "check-" + randomUUID() };
}

/** @param {BrowserWindow} win */
function isolate(win) {
  const contents = win.webContents;
  contents.setWindowOpenHandler(() => ({ action: "deny" }));
  contents.on("will-navigate", (event) => event.preventDefault());
  contents.on("will-redirect", (event) => event.preventDefault());
  contents.session.setPermissionRequestHandler((_web, _perm, callback) => callback(false));
  contents.session.setPermissionCheckHandler(() => false);
}

/** Select exactly one accessibility node. Never silently pick the first
 * of several buttons with the same name.
 * @param {Electron.Debugger} dev @param {string} role @param {string} name */
async function locate(dev, role, name) {
  /** @type {{nodes:AXNode[]}} */
  const { nodes } = await dev.sendCommand("Accessibility.getFullAXTree");
  const matches = nodes.filter((n) => !n.ignored && n.role?.value === role && (!name || n.name?.value === name));
  const backendNodeId = matches[0]?.backendDOMNodeId;
  if (!backendNodeId || matches.length !== 1) {
    throw Error(`Expected one ${role}${name ? " named “"+name+"”" : ""}. Found ${matches.length}.`);
  }
  const {model} = await dev.sendCommand("DOM.getBoxModel", {backendNodeId});
  return { backendNodeId, quad: /** @type {number[]} */ (model.border) };
}

/** @param {Electron.Debugger} dev */
async function settle(dev) {
  await dev.sendCommand("Runtime.evaluate", {
    expression: "document.fonts.ready.then(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r(true)))))",
    awaitPromise:true, returnByValue:true,
  });
}

/** @param {Electron.Debugger} dev @param {string} name */
async function clickButton(dev, name) {
  const { backendNodeId, quad } = await locate(dev,"button",name);
  const box = inspectBox(quad,1280,800,"visible");
  if (!box.passed) throw Error("The button is outside the viewport.");
  const x = box.x + box.width / 2, y = box.y + box.height / 2;
  const {object} = await dev.sendCommand("DOM.resolveNode",{backendNodeId});
  const hit = await dev.sendCommand("Runtime.callFunctionOn", {objectId:object.objectId,
    functionDeclaration:"function(x,y){return !this.disabled && this.contains(document.elementFromPoint(x,y))}",
    arguments:[{value:x},{value:y}],returnByValue:true});
  if (hit.result.value !== true) throw Error("The selected button is disabled or covered.");
  for (const type of ["mousePressed","mouseReleased"]) {
    await dev.sendCommand("Input.dispatchMouseEvent", { type, x, y, button:"left", clickCount:1 });
  }
  await settle(dev);
}

/** One load, then a real resize with the page's state preserved.
 * @param {BrowserWindow} owner @param {CheckInput} input @param {string} scheme */
async function checkAppearance(owner, input, scheme) {
  const target = new BrowserWindow({ show:false, width:1280, height:800, useContentSize:true, webPreferences:{...preferences(),offscreen:true} });
  isolate(target);
  const close = () => { if (!target.isDestroyed()) target.destroy(); };
  owner.once("closed",close);
  const contents = target.webContents;
  const session = contents.session;
  const origin = new URL(input.url).origin;
  session.webRequest.onBeforeRequest((req, callback) => {
    callback({ cancel: !permittedResource(origin, req.url, req.method) });
  });
  session.on("will-download", (e) => e.preventDefault());
  const dev = contents.debugger;
  /** @type {Measurement[]} */
  const measurements = [];
  // A development page can hold its load event or document.fonts.ready
  // forever. Destroying its hidden window also terminates a stuck CDP call.
  const deadline = setTimeout(close, 20000);
  try {
    await session.setProxy({mode:"direct"});
    // Chromium needs a renderer before Accessibility.enable can respond.
    // Attaching to a brand new hidden window hung on the first check.
    await target.loadURL("about:blank");
    dev.attach();
    await dev.sendCommand("Emulation.setEmulatedMedia",{ features:[{name:"prefers-color-scheme",value:scheme}] });
    for (const [width, height] of /** @type {const} */ ([[1280,800],[1024,700]])) {
      const label = `${scheme} · ${width} × ${height}`;
      await dev.sendCommand("Emulation.setDeviceMetricsOverride", {width,height,mobile:false,deviceScaleFactor:1});
      if (!measurements.length) {
        await target.loadURL(input.url);
        await dev.sendCommand("Accessibility.enable");
      }
      await settle(dev);
      if (!measurements.length && input.click) await clickButton(dev,input.click);
      if (new URL(contents.getURL()).origin !== origin) throw Error("The page left the approved origin.");
      let passed = false, detail;
      try {
        const {quad,backendNodeId} = await locate(dev,input.role,input.name);
        const box = inspectBox(quad,width,height,input.check);
        const {object} = await dev.sendCommand("DOM.resolveNode",{backendNodeId});
        const visible = await dev.sendCommand("Runtime.callFunctionOn",{ objectId:object.objectId,
          functionDeclaration:"function(){return this.checkVisibility({opacityProperty:true, visibilityProperty:true})}",
          returnByValue:true });
        passed = box.passed && visible.result.value === true;
        detail = `x ${box.x} · y ${box.y} · width ${box.width} · height ${box.height}`;
        if (visible.result.value !== true) detail += " · hidden";
      } catch (error) {
        detail = error instanceof Error ? error.message : "Element unavailable";
      }
      const {data} = await dev.sendCommand("Page.captureScreenshot",{format:"png",fromSurface:true});
      measurements.push({label, passed, detail, image:data});
    }
  } catch (error) {
    measurements.push({label:scheme, passed:false, detail:target.isDestroyed() ? "Page closed or timed out." :
      error instanceof Error ? error.message : "Page unavailable."});
  } finally {
    clearTimeout(deadline);
    owner.removeListener("closed",close);
    close();
    session.webRequest.onBeforeRequest(null);
    await session.clearStorageData().catch(() => {});
  }
  return measurements;
}

// Executed only in the app's own inert control document. No remote page
// markup or URL is interpolated into a script. Results are inserted as text.
const waitForInput = `new Promise(resolve => {
  const form=document.querySelector('form');
  const button=form.querySelector('button');
  button.disabled=false;
  form.onsubmit=(event)=>{
    event.preventDefault();
    if(button.disabled)return;
    button.disabled=true;
    document.getElementById('results').replaceChildren();
    document.getElementById('status').textContent='Checking both appearances…';
    resolve(Object.fromEntries(new FormData(form)));
  };
})`;

/** @param {BrowserWindow} parent */
export async function openCheckWindow(parent) {
  const win = new BrowserWindow({parent,modal:true, width:710,height:710, minWidth:520,minHeight:520,
    show:false, webPreferences:preferences()});
  isolate(win);
  const close = () => { if(!win.isDestroyed()) win.destroy(); };
  parent.once("closed",close);
  const page = win.webContents;
  try {
    await win.loadFile(fileURLToPath(new URL("./checkPage.html",import.meta.url)));
    win.show();
    while (!win.isDestroyed()) {
      const data = await page.executeJavaScript(waitForInput);
      /** @type {Measurement[]} */
      const rows = [];
      let status;
      try {
        const input = validateCheck(data,parent.webContents.getURL());
        for (const scheme of ["light","dark"]) {
          if (win.isDestroyed()) return;
          rows.push(...await checkAppearance(win,input,scheme));
        }
        const passed = rows.filter((r) => r.passed).length;
        const condition = input.check === "edges" ? "Flush edges" : "Visible in the viewport";
        const action = input.click ? ` after clicking “${input.click}”` : "";
        status = `${passed} of 4 passed · ${condition} · ${input.role} ${input.name}${action} · ${input.url}`;
      } catch (error) {
        status = error instanceof Error ? error.message : "Unable to check this page.";
      }
      if (win.isDestroyed()) return;
      await page.executeJavaScript(`((status,rows)=>{
        document.getElementById("status").textContent=status;
        const container=document.getElementById("results");
        rows.forEach((row,i)=>{
          const details=document.createElement("details");
          const summary=document.createElement("summary");
          summary.textContent=(row.passed?"Passed":"Failed")+" · "+row.label+"\\n"+row.detail;
          details.append(summary);
          if(row.image){
            const img=document.createElement("img");
            img.alt=row.label;img.src="data:image/png;base64,"+row.image;
            const link=document.createElement("a");
            link.href=img.src; link.download="page-check-"+(i+1)+".png";link.textContent="Save screenshot";
            details.append(img,link);
          }
          container.append(details);
        });
        document.getElementById("status").scrollIntoView({block:"nearest"});
      })(${JSON.stringify(status)},${JSON.stringify(rows)})`);
    }
  } catch (error) {
    if (!win.isDestroyed()) throw error;
  } finally {
    parent.removeListener("closed",close);
    close();
  }
}
