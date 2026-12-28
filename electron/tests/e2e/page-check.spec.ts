import { createServer } from "node:http";
import { once } from "node:events";
import { expect, test, _electron as electron } from "@playwright/test";
import { createTempProject, ELECTRON_APP_DIR, teardownTempProject } from "./harness.js";

test("desktop sidebar geometry and a local accessibility check with pass and fail screenshots", async ({}, info) => {
  const project = createTempProject();
  let leaked = false;
  const cookies: string[] = [];
  const other = createServer((_req, res) => { leaked = true; res.end(); });
  other.listen(0,"127.0.0.1");
  await once(other,"listening");
  const address = (server: typeof other) => {
    const port = server.address();
    if (!port || typeof port === "string") throw Error("no assigned port");
    return "http://127.0.0.1:"+port.port;
  };
  const server = createServer((req, res) => {
    if (req.url === "/pass") cookies.push(req.headers.cookie ?? "");
    res.writeHead(200,{"content-type":"text/html","set-cookie":"private=1"});
    res.end(`<!doctype html><style>body{margin:0}nav{position:absolute;top:0;left:${req.url==="/fail"?6:0}px;width:230px;height:100vh;background:#eee}
      @media(prefers-color-scheme:dark){body{background:#222;color:white}nav{background:#444}}</style>
      <button onclick="document.querySelector('nav').hidden=false">Open panel</button>
      <nav hidden aria-label="sessions">Sessions</nav><img src="${address(other)}/asset">`);
  });
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  try {
    const executablePath = process.env.HEPH_CHECK_PACKAGED;
    const env: Record<string,string> = {...project.env};
    if (executablePath) delete env.HEPHAESTUS_BIN;
    const app = await electron.launch({
      ...(executablePath ? {executablePath} : {args:[ELECTRON_APP_DIR]}),
      cwd:project.projectDir, env,
    });
    try {
      const page = await app.firstWindow();
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn","connected");
      const sidebar = page.getByRole("navigation",{name:"sessions",exact:true});
      for (const colorScheme of ["light","dark"] as const) {
        await page.emulateMedia({colorScheme});
        for (const [width,height] of [[1280,800],[1024,700]] as const) {
          await page.setViewportSize({width,height});
          await expect(sidebar).toBeVisible();
          expect(await sidebar.ariaSnapshot()).toContain('navigation "sessions"');
          expect(await sidebar.boundingBox()).toMatchObject({x:0,y:0,height});
          await expect(sidebar.getByRole("button",{name:"settings",exact:true})).toBeInViewport({ratio:1});
          await info.attach(`sidebar-${colorScheme}-${width}`,{body:await page.screenshot({path:info.outputPath(`sidebar-${colorScheme}-${width}.png`)}),contentType:"image/png"});
        }
      }
      const next = app.waitForEvent("window");
      await app.evaluate(({Menu}) => {
        const item = Menu.getApplicationMenu()?.items.find(i => i.label === "View")?.submenu?.items.find(i=>i.label==="Check Local Page…");
        if (!item) throw Error("missing menu item");
        item.click();
      });
      const check = await next;
      await check.getByLabel("Accessible name", {exact:true}).fill("sessions");
      await check.locator('[name="click"]').fill("Open panel");
      const submit = check.getByRole("button",{name:"Run check"});
      await check.getByLabel("Development URL").fill("https://example.org");
      await submit.click();
      await expect(check.getByRole("status")).toContainText("local HTTP");
      for (const [path, result] of [["pass","4 of 4 passed"],["fail","0 of 4 passed"]] as const) {
        await check.getByLabel("Development URL").fill(address(server)+"/"+path);
        await submit.click();
        await expect(check.getByRole("status")).toContainText(result);
        await expect(check.locator("#results img")).toHaveCount(4);
        await expect(check.locator("#results summary").first()).toContainText(path==="pass"?"x 0 · y 0":"x 6 · y 0");
        await check.locator("#results summary").first().click();
        await expect(check.locator("#results img").first()).toBeVisible();
        await info.attach("browser-"+path,{body:await check.screenshot({fullPage:true,path:info.outputPath("browser-"+path+".png")}),contentType:"image/png"});
      }
      expect(cookies).toEqual(["",""]);
      expect(leaked).toBe(false);
      await check.close();
    } finally { await app.close(); }
  } finally {
    server.close();
    other.close();
    await teardownTempProject(project);
  }
});
