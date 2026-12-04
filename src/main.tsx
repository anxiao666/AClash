import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";

window.addEventListener("contextmenu", (e) => {
  const target = e.target as HTMLElement | null;
  const isEditable =
    target instanceof HTMLInputElement ||
    target instanceof HTMLTextAreaElement ||
    Boolean(target?.isContentEditable);
  const hasSelection = Boolean(window.getSelection()?.toString());
  if (!isEditable && !hasSelection) {
    e.preventDefault();
  }
});

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
