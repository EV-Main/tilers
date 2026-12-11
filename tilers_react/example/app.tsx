// Plain React cards in a dock. The host's server is this tab's sessionStorage: `?keys=own` hears keys itself,
// otherwise a stand-in for the page's KeymapProvider records the `ev:keymap` bindings the dock hands it.

"use client";

import { type Band, Dock, type DockHandle, type Layouts, type Panel } from "@evinvest/tilers-react";
import { KEYMAP_EVENT, keymapDetail } from "@evinvest/mfe";
import { useEffect, useRef, useState } from "react";

const SAVED = "example-saved";
declare global {
  interface Window {
    saves: [Band, string][];
    bound: Map<string, () => void>;
  }
}

/** What a page does before the dock mounts: fetch the saved layouts (here, from the tab), and listen for keys. */
function host(): () => void {
  window.saves = [];
  window.bound = new Map();
  const onKeymap = (e: Event) => {
    const { binding, signal } = keymapDetail(e);
    if (!("run" in binding)) throw new Error("the example's host takes leaves");
    window.bound.set(binding.id, binding.run.run);
    signal.addEventListener("abort", () => window.bound.delete(binding.id), { once: true });
  };
  window.addEventListener(KEYMAP_EVENT, onKeymap);
  return () => window.removeEventListener(KEYMAP_EVENT, onKeymap);
}

function Card({ name, rows }: { name: string; rows: number }) {
  const [n, setN] = useState(0);
  return (
    <div className="card" data-card={name}>
      <button onClick={() => setN(n + 1)}>{name}: {n}</button>
      {Array.from({ length: rows }, (_, i) => (
        <div key={i}>{name} row {i}</div>
      ))}
    </div>
  );
}

const panels: Panel[] = [
  { id: "leads", title: "Leads", content: <Card name="leads" rows={200} />, hidden: "keep", min: { w: 12, h: 6, unit: "rem" } },
  { id: "notes", title: "Notes", content: <Card name="notes" rows={3} />, hidden: "unmount" },
  { id: "stats", title: "Stats", content: <Card name="stats" rows={5} />, hidden: "unmount" },
];

export function App() {
  const dock = useRef<DockHandle>(null);
  const [saved, setSaved] = useState<Layouts>();
  const [keys, setKeys] = useState<"page" | "own">("page");
  useEffect(() => {
    const unhost = host();
    setKeys(new URLSearchParams(location.search).get("keys") === "own" ? "own" : "page");
    setSaved(JSON.parse(sessionStorage.getItem(SAVED) ?? "{}"));
    return unhost;
  }, []);
  const save = (band: Band, json: string) => {
    window.saves.push([band, json]);
    sessionStorage.setItem(SAVED, JSON.stringify({ ...JSON.parse(sessionStorage.getItem(SAVED) ?? "{}"), [band]: json }));
    dock.current!.notify("Saved");
  };
  return (
    <>
      <div id="bar">
        <button id="save" onClick={() => dock.current!.save()}>Save</button>
        <button
          id="reset"
          onClick={() => {
            sessionStorage.removeItem(SAVED);
            dock.current!.reset();
          }}
        >
          Reset
        </button>
      </div>
      <div id="frame">
        {saved && <Dock ref={dock} panels={panels} store={{ saved, save }} keys={keys} />}
      </div>
    </>
  );
}
