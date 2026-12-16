import { test } from "node:test";
import assert from "node:assert/strict";
import { tablePlot, type BoundTable } from "../src/presentation/table-plot.ts";

const source: BoundTable = { kind:"TABLE", headers:["Region","Sales"], rows:[["West","12"],["East","-3"]] };

test("local chart keeps row order, signs and source cells for every supported kind", () => {
  for (const kind of ["BAR","LINE","AREA"] as const) {
    const model = tablePlot(source,0,1,kind);
    assert.ok(model);
    assert.deepEqual(model.categories,["West","East"]);
    assert.deepEqual(model.series[0]?.sourceValues,["12","-3"]);
    assert.equal(model.semantics.aggregation,"NONE");
  }
});
test("invalid source cells and ambiguous selections leave the table unchanged", () => {
  for (const cell of [null,false,"","NaN","1,000","$10","1e999"]) {
    assert.equal(tablePlot({...source,rows:[["West",cell],["East","0"]]},0,1,"BAR"),null);
  }
  for (const index of [0,2,-1,1.5]) assert.equal(tablePlot(source,0,index,"BAR"),null);
  assert.equal(tablePlot({...source,rows:Array(61).fill(["West","1"])},0,1,"LINE"),null);
});
