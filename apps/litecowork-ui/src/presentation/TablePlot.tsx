import { useState } from "react";
import { ChartBlock } from "./ChartBlock";
import { tablePlot, type BoundTable } from "./table-plot";
import type { ChartKind } from "./chart-model";

export function TablePlot({ table }: { table: BoundTable }) {
  const [open, setOpen] = useState(false);
  const [category, setCategory] = useState(0);
  const [series, setSeries] = useState(-1);
  const [kind, setKind] = useState<ChartKind>("BAR");
  if (table.headers.length < 2 || table.rows.length < 2 || table.rows.length > 60) return null;
  const model = open && series >= 0 ? tablePlot(table, category, series, kind) : null;
  const options = table.headers.map((label, index) =>
    <option key={index} value={index}>{index + 1}. {label}</option>);
  return <details className="table-plot" onToggle={e => setOpen(e.currentTarget.open)}>
    <summary>Chart this table</summary>
    {open && <>
      <div className="table-plot-options">
        <label>Labels<select value={category} onChange={e => setCategory(Number(e.target.value))}>{options}</select></label>
        <label>Values<select value={series} onChange={e => setSeries(Number(e.target.value))}>
          <option value={-1}>Choose a numeric column</option>{options}
        </select></label>
        <label>Chart<select value={kind} onChange={e => setKind(e.target.value as ChartKind)}>
          <option value="BAR">Bar</option><option value="LINE">Line</option><option value="AREA">Area</option>
        </select></label>
      </div>
      <p role="status">{series < 0 ? "Preview locally using the original row order."
        : model ? "Local preview only. Values are unchanged."
        : "Choose distinct labels and values with complete rows of plain numbers. The original table remains available."}</p>
      {model && <ChartBlock model={model} />}
    </>}
  </details>;
}
