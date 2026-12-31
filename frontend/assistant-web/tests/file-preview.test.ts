import {expect, test} from "bun:test";
import {createElement} from "react";
import {renderToStaticMarkup} from "react-dom/server";
import "../src/i18n";
import {FilePreview} from "../src/files/FilePreview";

function read(name:string, text:string) {
  return renderToStaticMarkup(createElement(FilePreview,{file:{name,text,type:"text/plain"}}));
}

test("V07 Rome delimited preview keeps column headers, quotes, line breaks and inert cells",()=>{
  const html=read("data.csv",'name,value\n"two\nlines",=1+2\nx,<script>bad()</script>');
  expect(html).toContain("min-w-full border-collapse text-left text-ui");
  expect(html.match(/<th /g)).toHaveLength(2);
  expect(html).toContain("two\nlines");
  expect(html).toContain("=1+2");
  expect(html).toContain("&lt;script&gt;");
  expect(html).not.toContain("<script>");
  expect(read("empty.tsv","")).not.toContain("<table");
  expect(read("bad.csv",'"unfinished')).toContain("<pre>");
});

test("V07 markdown uses the Rome scroll surface with local controls outside inert content",()=>{
  const html=read("notes.md","**hello** ![test](https://example.invalid/img)");
  expect(html).toContain("min-h-0 flex-1 overflow-auto bg-surface p-4 md:p-6");
  expect(html).toContain('data-streamdown="strong"');
  expect(html.match(/<button /g)).toHaveLength(2);
  expect(html).toContain("data-toggle-source");
  expect(html).toContain("data-copy-source");
  expect(html.slice(html.indexOf("overflow-auto"))).not.toContain("<button");
  expect(html).not.toMatch(/<(img|script|iframe|a)\b/);
});

test("V08 Rome file rows keep a distinct version and independent source action",async()=>{
  const {FileRow}=await import("../src/library/FileRow");
  for(const revision of ["1","2"]) {
    const html=renderToStaticMarkup(createElement(FileRow,{
      name:"report.md",revision,onSelect:()=>{},action:createElement("button",{},"Source"),
    }));
    expect(html).toContain("flex w-full select-none items-stretch rounded-8");
    expect(html).toContain("report.md · v"+revision);
    expect(html).toContain("lucide-file-text");
    expect(html.match(/<button/g)).toHaveLength(2);
  }
});

test("V07 long tables keep column headings visible and the final row readable",()=>{
  const html=read("long.tsv","index\tdata\n"+Array.from({length:800},(_,i)=>i+"\trow-"+i).join("\n"));
  expect(html.match(/<tr/g)).toHaveLength(801);
  expect(html).toContain("row-799");
  expect(html.includes('<thead class="sticky top-0')).toBe(true);
});

test("W4 Office text fallback never executes markup, formulas, macros or ZIP content",()=>{
  for(const name of ["report.docx","table.xlsx"]) {
    const html=read(name,"<script>bad()</script>\n=1+2");
    expect(html).toContain("data-document-text");
    expect(html).toContain("&lt;script&gt;");
    expect(html).toContain("=1+2");
    expect(html).not.toMatch(/<(script|iframe|a)\b/);
    expect(read(name,"PK\x03\x04binary")).not.toContain("binary");
  }
  expect(read("macro.xlsm","hidden-macro")).not.toContain("hidden-macro");
  expect(read("macro.docm","hidden-macro")).not.toContain("hidden-macro");
});
