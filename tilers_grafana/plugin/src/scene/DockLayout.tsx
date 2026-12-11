import { css } from '@emotion/css';
import React, { useEffect, useRef, useState } from 'react';
import { GrafanaTheme2 } from '@grafana/data';
import { GridPos } from '@grafana/schema';
import { LazyLoader, SceneComponentProps, SceneObjectBase, SceneObjectState, VariableDependencyConfig, VizPanel } from '@grafana/scenes';
import { ContextMenu, Menu, useStyles2 } from '@grafana/ui';

import { Dock, type DockHandle, type Panel } from '@evinvest/tilers-react';
import { cached, compile, Precompile, Size } from './precompile';

/** Grafana's dashboard grid. */
const GRID_COLUMNS = 24;

/** What a panel's content needs, in rem (`0` = nothing beyond the chrome), or a size to compile. */
export type DockSpec = { minWRem: number; minHRem: number } | { precompile: Precompile };

interface DockLayoutState extends SceneObjectState {
  children: VizPanel[];
  /** By panel key, which is also the panel's dock id. */
  gridPos: Record<string, GridPos>;
  /** By panel key. */
  dock: Record<string, DockSpec>;
  storageKey: string;
  /** An embedding page answers with the published layouts (`?_tilers.host`); nothing mounts before it does. */
  host: boolean;
  /** Interpolated, by panel key. */
  titles: Map<string, string>;
}

const BANDS = ['sm', 'md', 'xl'];

interface HostAnswer {
  published: Map<string, string>;
  publish: boolean;
}

/** The embedding page's `host` message, which is untrusted input: whatever is off throws, naming it. */
function parseHost(m: Record<string, unknown>): HostAnswer {
  const { published, publish } = m;
  if (typeof publish !== 'boolean') {
    throw new Error(`tilers host message: "publish" must be a boolean, got ${JSON.stringify(publish)}`);
  }
  if (typeof published !== 'object' || published === null || Array.isArray(published)) {
    throw new Error(`tilers host message: "published" must be an object, got ${JSON.stringify(published)}`);
  }
  const layouts = new Map<string, string>();
  for (const [band, layout] of Object.entries(published)) {
    if (!BANDS.includes(band)) {
      throw new Error(`tilers host message: published band "${band}" is not one of ${BANDS.join(', ')}`);
    }
    if (typeof layout !== 'string') {
      throw new Error(`tilers host message: published["${band}"] must be a layout string, got ${typeof layout}`);
    }
    layouts.set(band, layout);
  }
  return { published: layouts, publish };
}

/** The dashboard body: panels laid out by the tilers grid, each rendered natively through a portal. */
export class DockLayout extends SceneObjectBase<DockLayoutState> {
  public static Component = DockLayoutRenderer;

  protected _variableDependency = new VariableDependencyConfig(this, { variableNames: [], onAnyVariableChanged: () => this.retitle() });

  public constructor(state: DockLayoutState) {
    super(state);
    this.addActivationHandler(() => this.retitle());
  }

  private retitle() {
    this.setState({ titles: new Map(this.state.children.map((p) => [p.state.key!, p.interpolate(p.state.title, undefined, 'text')])) });
  }
}

function DockLayoutRenderer({ model }: SceneComponentProps<DockLayout>) {
  const { children, gridPos, dock: specs, storageKey, host, titles } = model.useState();
  const styles = useStyles2(getStyles);
  const pointer = useRef({ x: 0, y: 0 });
  const dock = useRef<DockHandle>(null);
  const [answer, setAnswer] = useState<HostAnswer>();
  const [menu, setMenu] = useState<{ tile: bigint; x: number; y: number; closed: VizPanel[] }>();
  const [sizes, setSizes] = useState<ReadonlyMap<string, Size>>(new Map());

  useEffect(() => {
    if (!host) {
      return;
    }
    let answered = false;
    const onMessage = (e: MessageEvent) => {
      const m = e.data;
      if (e.source !== window.parent || typeof m !== 'object' || m === null || !('tilers' in m)) {
        return; // not addressed to us
      }
      switch (m.tilers) {
        case 'host':
          if (answered) {
            throw new Error('tilers host message: a second `host` for one `ready`');
          }
          answered = true;
          setAnswer(parseHost(m));
          break;
        case 'notify':
          if (!answered) {
            throw new Error('tilers notify message: arrived before `host`');
          }
          if (typeof m.text !== 'string') {
            throw new Error(`tilers notify message: "text" must be a string, got ${JSON.stringify(m.text)}`);
          }
          if (!dock.current) {
            throw new Error('tilers notify message: no dock is mounted to show it');
          }
          dock.current.notify(m.text);
          break;
        default:
          throw new Error(`tilers message: unknown kind ${JSON.stringify(m.tilers)}`);
      }
    };
    window.addEventListener('message', onMessage);
    window.parent.postMessage({ tilers: 'ready' }, '*'); // the parent's origin is unknowable, and a layout is no secret
    return () => {
      window.removeEventListener('message', onMessage);
      setAnswer(undefined);
    };
  }, [host]);

  // A slot is the panel's for the dock's lifetime, so each precompile miss compiles once per mount.
  const compiling = useRef(new Map<string, AbortController>());
  useEffect(() => {
    const live = compiling.current;
    return () => {
      live.forEach((a) => a.abort());
      live.clear();
    };
  }, [children, gridPos, specs, storageKey, answer]);
  const onSlot = (p: VizPanel, slot: HTMLElement) => {
    const key = p.state.key!;
    const spec = specs[key];
    if (!('precompile' in spec) || compiling.current.has(key) || cached(spec.precompile)) {
      return;
    }
    const abort = new AbortController();
    compiling.current.set(key, abort);
    compile(spec.precompile, p, slot, abort.signal).then(
      (size) => setSizes((m) => new Map(m).set(key, size)),
      (e) => {
        if (!abort.signal.aborted) {
          throw e;
        }
      }
    );
  };

  const panels: Panel[] = children.map((p) => {
    const key = p.state.key!;
    const g = gridPos[key];
    const spec = specs[key];
    const min =
      'precompile' in spec
        ? { ...(sizes.get(key) ?? cached(spec.precompile) ?? { w: 0, h: 0 }), unit: 'px' as const }
        : { w: spec.minWRem, h: spec.minHRem, unit: 'rem' as const };
    return {
      id: key,
      title: titles.get(key) ?? p.state.title,
      hidden: 'keep', // a precompile measures in the slot of a panel not yet shown
      min,
      at: { x: g.x!, y: g.y!, w: g.w, h: g.h },
      content: (
        // the dock's slot is this wrapper's parent: a precompile measures there
        <div className={styles.fill} ref={(el) => el && onSlot(p, el.parentElement!)}>
          <LazyLoader key={key} className={styles.fill}>
            <p.Component model={p} />
          </LazyLoader>
        </div>
      ),
    };
  });
  return (
    <div className={styles.wrap} onPointerDownCapture={(e) => (pointer.current = { x: e.clientX, y: e.clientY })}>
      {host && !answer ? (
        <div className={styles.waiting}>Waiting for the embedding page…</div>
      ) : (
        <div className={styles.root}>
        <Dock
          ref={dock}
          panels={panels}
          columns={GRID_COLUMNS}
          store={{ key: storageKey }}
          published={answer && Object.fromEntries(answer.published)}
          onPublish={answer?.publish ? (band, layout) => window.parent.postMessage({ tilers: 'publish', band, layout }, '*') : undefined}
          keys="own"
          onAdd={(tile) => {
            const hosted = dock.current!.hosted();
            setMenu({ tile, ...pointer.current, closed: children.filter((p) => !hosted.includes(p.state.key!)) });
          }}
        />
        </div>
      )}
      {menu && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          onClose={() => setMenu(undefined)}
          renderMenuItems={() =>
            menu.closed.length ? (
              menu.closed.map((p) => (
                <Menu.Item key={p.state.key} label={titles.get(p.state.key!)!} onClick={() => dock.current!.add(menu.tile, p.state.key!)} />
              ))
            ) : (
              <Menu.Item label="Every panel is open" disabled />
            )
          }
        />
      )}
    </div>
  );
}

const getStyles = (theme: GrafanaTheme2) => ({
  wrap: css({
    position: 'relative',
    flex: '1 1 auto',
    minHeight: 0,
    '--tl-group-bg': theme.colors.background.primary,
    '--tl-tabstrip-bg': theme.colors.background.secondary,
    '--tl-tab-bg': theme.colors.background.secondary,
    '--tl-tab-border': theme.colors.border.weak,
    '--tl-tab-active-bg': theme.colors.background.primary,
    '--tl-tab-active-fg': theme.colors.text.primary,
    '--tl-fg': theme.colors.text.secondary,
    '--tl-content-pad': '0',
  }),
  root: css({ position: 'absolute', inset: 0 }),
  waiting: css({ position: 'absolute', inset: 0, display: 'grid', placeItems: 'center', color: theme.colors.text.secondary }),
  fill: css({ width: '100%', height: '100%' }),
});
