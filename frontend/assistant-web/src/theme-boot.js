(() => {
  const root = document.documentElement;
  let theme, mode;
  try {
    theme = localStorage.getItem("flowy-theme-name");
    mode = localStorage.getItem("flowy-theme");
  } catch { /* Storage can be disabled. */ }
  root.dataset.theme = theme === "slate" ? "slate" : "ember";
  root.classList.toggle("dark", mode === "dark" ||
    (mode !== "light" && matchMedia("(prefers-color-scheme: dark)").matches));
})();
