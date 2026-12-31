import {mkdir} from "node:fs/promises";

export async function capture(page,name){
  if(!process.env.ROME_CAPTURE)return;
  const dir=".scratch/redo/visual";
  await mkdir(dir,{recursive:true});
  await page.evaluate(()=>document.fonts.ready);
  await page.waitForTimeout(300);
  await page.screenshot({path:dir+"/"+page.viewportSize().width+"-"+name+".png"});
}
