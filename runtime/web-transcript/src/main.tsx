import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "streamdown/styles.css";
import "./index.css";

const root = document.getElementById("root");
if (!root) throw new Error("missing #root");
createRoot(root).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
