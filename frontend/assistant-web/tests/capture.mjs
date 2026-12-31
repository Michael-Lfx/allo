import {mkdir,writeFile} from "node:fs/promises";

export async function capture(page,name){
  if(!process.env.ROME_CAPTURE)return;
  const dir=".scratch/redo/visual";
  await mkdir(dir,{recursive:true});
  await page.evaluate(()=>document.fonts.ready);
  await page.waitForTimeout(300);
  await page.screenshot({path:dir+"/"+page.viewportSize().width+"-"+name+".png"});
}

// Vite preview only. Keep names of actually executed functions, never source or input data.
export async function startCoverage(page){
  if(process.env.ROME_COVERAGE)await page.coverage.startJSCoverage();
}
export async function saveCoverage(page,scenario){
  if(!process.env.ROME_COVERAGE)return;
  const rows={};
  for(const {url,functions} of await page.coverage.stopJSCoverage()){
    if(!url.startsWith("http://127.0.0.1:"))continue;
    const path=new URL(url).pathname;
    if(!path.startsWith("/src/"))continue;
    rows[path.slice(5)]=functions.filter(fn=>fn.functionName&&fn.ranges[0].count>0).map(fn=>fn.functionName);
  }
  await mkdir(".scratch/redo",{recursive:true});
  await writeFile(".scratch/redo/coverage-"+scenario+"-"+page.viewportSize().width+".json",JSON.stringify(rows));
}
