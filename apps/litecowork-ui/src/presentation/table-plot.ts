import { buildChartModel, type ChartKind } from "./chart-model.ts";
import type { RichBlock } from "./rich-presentation.ts";

export type BoundTable = Extract<RichBlock, { kind: "TABLE" }>;

// A reader's temporary view. No persisted agent intent or invented metric units.
export function tablePlot(table: BoundTable, category: number, series: number, kind: ChartKind) {
  if (table.rows.length < 2 || table.rows.length > 60 ||
      table.rows.some(row => row.length !== table.headers.length ||
        row.some(cell => typeof cell !== "string"))) return null;
  const x = table.headers[category]?.trim();
  const y = table.headers[series]?.trim();
  if (!x || !y || x === y || !Number.isInteger(category) || !Number.isInteger(series)) return null;
  const unit = "raw values";
  const interval = "source row order";
  return buildChartModel({ headers: table.headers, rows: table.rows as string[][] }, {
    categoryColumnIndex: category, seriesColumnIndexes: [series], chartKind: kind,
    accessibleSummary: `${y} by ${x} in ${interval}. Plot uses ${unit}, unit scale, no aggregation.`,
    semantics: { unit, scale: "UNIT", time_interval: interval, aggregation: "NONE" },
  });
}
