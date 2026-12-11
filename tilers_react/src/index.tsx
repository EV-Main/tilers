"use client";

import { dispatchKeymap, type ElementBinding } from "@evinvest/mfe";
import { createElement, forwardRef, useEffect, useImperativeHandle, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

import init, { type Dock as Engine, mount, Seed, Unit } from "./wasm/tilers_react.js";

export type Band = "sm" | "md" | "xl";
/** A layout JSON per band, as `save`/`onPublish` handed it over. */
export type Layouts = Partial<Record<Band, string>>;

export interface Panel {
  /** Stable: a saved layout names panels by it. */
  id: string;
  title: string;
  content: ReactNode;
  /** While not shown (an inactive tab, under a maximized tile, closed): `"unmount"` drops the element, `"keep"` keeps it mounted and hidden, with its state. */
  hidden: "unmount" | "keep";
  /** What the content needs below the tile's header; none = nothing beyond the chrome. */
  min?: { w: number; h: number; unit: "px" | "rem" };
  /** Where a fresh layout puts it, in `columns`; panels sharing a rect open as the tabs of one tile. */
  at?: { x: number; y: number; w: number; h: number };
}

/** Where `save` (and `leader s`) puts a band's layout: the browser's `localStorage`, or the host's own. */
export type DockStore = { key: string } | { saved: Layouts; save: (band: Band, json: string) => void };

export interface DockProps {
  panels: readonly Panel[];
  /** What every panel's `at` is counted in; without, every panel is a tab of one tile filling the dock. */
  columns?: number;
  /** Read when the dock mounts: a host-owned store's `saved` is fetched before it renders. */
  store?: DockStore;
  /** Defaults opened when the store has no layout for the band; read when the dock mounts. */
  published?: Layouts;
  /** Binds `leader S`: the band's layout, to become `published`. */
  onPublish?: (band: Band, json: string) => void;
  /** `"page"`: the page's `KeymapProvider` hears the keys, the dock's under the scope its `elements` gives `tilers-dock`. `"own"`: a listener of the dock's own. */
  keys: "page" | "own";
  /** The header's `+` in `tile`; without it there is none. */
  onAdd?: (tile: bigint) => void;
}

export interface DockHandle {
  /** What `leader s` does: the band's layout to the store. */
  save(): void;
  /** Back to the seed; the store keeps what it holds. */
  reset(): void;
  /** Open closed panel `id` as a tab of `tile`. */
  add(tile: bigint, id: string): void;
  /** Panel ids the layout hosts; the rest are closed. */
  hosted(): string[];
  /** The dock's toast. */
  notify(text: string): void;
}

let ready: Promise<unknown> | undefined;

/** A tilers dock over `panels`, filling its sized parent. Client-only: nothing renders before the engine loads. */
export const Dock = forwardRef<DockHandle, DockProps>(function Dock({ panels, columns, store, published, onPublish, keys, onAdd }, ref) {
  const host = useRef<HTMLElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const live = useRef<Engine>(undefined);
  const [engine, setEngine] = useState<Engine>();
  const [slots, setSlots] = useState<ReadonlyMap<string, HTMLElement>>(new Map());
  const hooks = useRef({ store, onPublish, onAdd });
  const latest = useRef({ panels, published });
  useEffect(() => {
    hooks.current = { store, onPublish, onAdd };
    latest.current = { panels, published };
  });

  const shape = JSON.stringify({
    panels: panels.map((p) => [p.id, p.at, p.hidden]),
    columns,
    store: store === undefined ? null : "key" in store ? store.key : "host",
    publish: onPublish !== undefined,
    keys,
    add: onAdd !== undefined,
  });
  useEffect(() => {
    let gone = false;
    (ready ??= init()).then(() => {
      if (gone) return;
      const { panels, published } = latest.current;
      const st = hooks.current.store;
      const seeds = panels.map((p) => {
        const s = new Seed(p.id, p.title, p.min?.w ?? 0, p.min?.h ?? 0, p.min?.unit === "px" ? Unit.Px : Unit.Rem, p.hidden === "keep");
        return p.at ? s.at(p.at.x, p.at.y, p.at.w, p.at.h) : s;
      });
      const bind = (b: ElementBinding) => {
        if ("children" in b) {
          const bound = b.children.map((c) => {
            const a = new AbortController();
            dispatchKeymap(host.current!, c, a.signal);
            return a;
          });
          return () => bound.forEach((a) => a.abort());
        }
        // A hosted element claims no root chord, so Esc (bound only while the dock has something to close) is heard here, after the page's keymap passed it.
        if (!("other" in b.on) || b.on.other.key !== "Escape") throw new Error(`tilers: a root binding the page can't take: ${JSON.stringify(b.on)}`);
        const run = b.run.run;
        const onKey = (e: KeyboardEvent) => {
          if (e.key !== "Escape" || e.defaultPrevented) return;
          e.preventDefault();
          run();
        };
        window.addEventListener("keydown", onKey);
        return () => window.removeEventListener("keydown", onKey);
      };
      const dock = mount(
        root.current!,
        seeds,
        columns,
        st !== undefined && "key" in st ? st.key : undefined,
        st !== undefined && "saved" in st ? new Map(Object.entries(st.saved)) : undefined,
        st !== undefined && "saved" in st ? (band: Band, json: string) => (hooks.current.store as { save: (b: Band, j: string) => void }).save(band, json) : undefined,
        new Map(Object.entries(published ?? {})),
        hooks.current.onPublish && ((band: Band, json: string) => hooks.current.onPublish!(band, json)),
        keys === "page" ? bind : undefined,
        (id: string, el: HTMLElement | null) =>
          setSlots((m) => {
            const next = new Map(m);
            if (el) next.set(id, el);
            else next.delete(id);
            return next;
          }),
        hooks.current.onAdd && ((tile: bigint) => hooks.current.onAdd!(tile)),
      );
      live.current = dock;
      setEngine(dock);
    });
    return () => {
      gone = true;
      const dock = live.current;
      live.current = undefined;
      setEngine(undefined);
      setSlots(new Map());
      dock?.unmount();
    };
  }, [shape]); // `shape` is what remounts; the rest is read at mount

  const titles = JSON.stringify(panels.map((p) => p.title));
  useEffect(() => {
    live.current?.set_titles(new Map(latest.current.panels.map((p) => [p.id, p.title])));
  }, [engine, titles]);
  const mins = JSON.stringify(panels.map((p) => p.min));
  useEffect(() => {
    for (const p of latest.current.panels) live.current?.set_min(p.id, p.min?.w ?? 0, p.min?.h ?? 0, p.min?.unit === "px" ? Unit.Px : Unit.Rem);
  }, [engine, mins]);

  useImperativeHandle(
    ref,
    () => {
      const need = () => live.current ?? (() => { throw new Error("tilers: the dock is not mounted yet"); })();
      return {
        save: () => need().save(),
        reset: () => need().reset(),
        add: (tile, id) => need().add_tab(tile, id),
        hosted: () => need().hosted(),
        notify: (text) => need().notify(text),
      };
    },
    [],
  );

  return createElement(
    "tilers-dock",
    { ref: host, style: { display: "block", position: "relative", width: "100%", height: "100%" } },
    createElement("div", { ref: root, style: { position: "absolute", inset: 0 } }),
    panels.map((p) => {
      const slot = slots.get(p.id);
      return slot && createPortal(p.content, slot, p.id);
    }),
  );
});
