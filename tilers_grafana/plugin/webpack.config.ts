import type { Configuration } from 'webpack';
import { merge } from 'webpack-merge';

import grafanaConfig, { type Env } from './.config/webpack/webpack.config';

// `@evinvest/tilers-react`'s wasm-bindgen glue fetches the module itself (`new URL(…, import.meta.url)`); webpack only emits it.
const config = async (env: Env): Promise<Configuration> =>
  merge(await grafanaConfig(env), {
    module: { rules: [{ test: /\.wasm$/, type: 'asset/resource' }] },
  });

export default config;
