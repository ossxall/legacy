# Instructions for `native-ui`

- When working on this project, consult `egui_plot-0.38.0/` when you need to verify the `egui_plot` API or behavior. It is the local reference copy for the version used by this project.
- Start with its `README.md` and `egui_plot/Cargo.toml`; for specific details, review the examples and source code inside that folder.
- Do not assume the API matches other versions of `egui_plot`: check the names, types, and signatures in this copy before implementing them.
- Treat `egui_plot-0.38.0/` as dependency code: do not modify it unless the task explicitly asks to change that dependency.
- Keep application changes in the `native-ui` code and do not change the dependency configuration just to consult this reference.

## Event logging

- Log every important application event with `AppLogger` (`src/app_log.rs`) so it appears in the UI's «Status and logs» dialog. Review `src/app.rs` to see how the dialog is displayed and how the logger is shared.
- Include, when applicable, the start and result of user actions, relevant state changes, loading operations, and network events (connection, disconnection, retries, and errors). Use `info` for the normal flow, `warning` for recoverable situations, and `error` for failures; add the feed context when available.
- Do not log every frame, market tick, or repetitive low-value event. Avoid including credentials or other sensitive data, and write clear messages that convey what happened and its result.

## Visual theme

- Maintain a dark, minimalist, high-contrast identity: black background (`#000000`), white text and axes (`#FFFFFF`), and a subtle LightSlateGray grid (`#778899`).
- In charts, use lime green (`#00FF00`) for the borders and wicks of both candle types, the price line, bullish signals, and important supports. Use a black body (`#000000`) for bullish candles and white (`#FFFFFF`) for bearish ones; volumes may use LimeGreen (`#32CD32`).
- Reserve red (`#FF0000`) for the Ask price, bearish signals, resistances, and risk levels such as Stop Loss. Use LightSlateGray (`#778899`) for Bid.
- For indicators, avoid competing visually with the candles: use cyan (`#00FFFF`) for the fast moving average, DodgerBlue (`#1E90FF`) for the slow one, Gold (`#FFD700`) for the trend EMA and entries, Magenta (`#FF00FF`) for VWAP, MediumPurple (`#9370DB`) for RSI, and DeepSkyBlue (`#00BFFF`) for MACD. Use DimGray (`#696969`) for Bollinger bands.
- For objects and signals, use DarkGreen (`#006400`) for demand zones, DarkRed (`#8B0000`) for supply zones, LimeGreen (`#32CD32`) for Take Profit, and Gainsboro (`#DCDCDC`) for annotations. The available secondary accents are MediumSeaGreen (`#3CB371`), GreenYellow (`#ADFF2F`), PaleGreen (`#98FB98`), Turquoise (`#40E0D0`), LightCoral (`#F08080`), and DarkSlateGray (`#2F4F4F`).
- Apply yellow and orange sparingly for alerts and relevant levels; reserve violets and magentas for secondary indicators or oscillators, and grays for grids, separators, and subtle annotations. Always preserve contrast and the consistent meaning of each color.

## Typography

- Apply this font-size scale consistently throughout the UI. Treat the token names as semantic design tokens; reuse or define them in the shared typography/theme configuration rather than scattering ad hoc sizes across components.

  | Token | Size | Use |
  | --- | ---: | --- |
  | `text-micro` | 10 px | Timestamps |
  | `text-xs` | 12 px | Order Book |
  | `text-sm` | 13 px | Secondary data |
  | `text-base` | 14 px | General text |
  | `text-lg` | 16 px | Navigation |
  | `text-xl` | 21 px | Subtitles |
  | `text-2xl` | 24 px | Headings |
  | `text-3xl` | 34 px | Main prices |
  | `text-4xl` | 42 px | KPIs |
  | `text-5xl` | 55 px | Highlight values |

- Choose the token by the role of the text, not by visual preference alone. Keep each role consistent across screens, and do not introduce a new size or change a token's value without an explicit design requirement.
- If the UI framework does not support named tokens directly, map these names to its font-size mechanism in one shared place; preserve the exact pixel values and semantic uses above.
