import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import "./needs-you-workspace.css";

export type NeedsYouWorkspaceTab = "DECISIONS" | "DELIVERY";

export function nextNeedsYouWorkspaceTab(current: NeedsYouWorkspaceTab, key: string): NeedsYouWorkspaceTab | null {
  if (key === "Home") return "DECISIONS";
  if (key === "End") return "DELIVERY";
  if (key === "ArrowRight") return current === "DECISIONS" ? "DELIVERY" : "DECISIONS";
  if (key === "ArrowLeft") return current === "DELIVERY" ? "DECISIONS" : "DELIVERY";
  return null;
}

export function NeedsYouWorkspace(props: {
  activeTab: NeedsYouWorkspaceTab;
  onTabChange: (tab: NeedsYouWorkspaceTab) => void;
  decisions: ReactNode;
  delivery: ReactNode;
}) {
  const decisionsTab = useRef<HTMLButtonElement>(null);
  const deliveryTab = useRef<HTMLButtonElement>(null);
  const [deliveryVisited, setDeliveryVisited] = useState(props.activeTab === "DELIVERY");

  useEffect(() => {
    if (props.activeTab === "DELIVERY") setDeliveryVisited(true);
  }, [props.activeTab]);

  function select(tab: NeedsYouWorkspaceTab, focus = false) {
    if (tab === "DELIVERY") setDeliveryVisited(true);
    props.onTabChange(tab);
    if (focus) (tab === "DECISIONS" ? decisionsTab : deliveryTab).current?.focus();
  }

  function onTabKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    const next = nextNeedsYouWorkspaceTab(props.activeTab, event.key);
    if (!next) return;
    event.preventDefault();
    select(next, true);
  }

  return (
    <div className="needs-you-workspace">
      <div className="needs-you-workspace-tabs" role="tablist" aria-label="Needs You views">
        <button
          ref={decisionsTab}
          id="needs-you-decisions-tab"
          type="button"
          role="tab"
          aria-selected={props.activeTab === "DECISIONS"}
          aria-controls="needs-you-decisions-panel"
          tabIndex={props.activeTab === "DECISIONS" ? 0 : -1}
          onClick={() => select("DECISIONS")}
          onKeyDown={onTabKeyDown}
        >
          Decisions &amp; approvals
        </button>
        <button
          ref={deliveryTab}
          id="needs-you-delivery-tab"
          type="button"
          role="tab"
          aria-selected={props.activeTab === "DELIVERY"}
          aria-controls="needs-you-delivery-panel"
          tabIndex={props.activeTab === "DELIVERY" ? 0 : -1}
          onClick={() => select("DELIVERY")}
          onKeyDown={onTabKeyDown}
        >
          Delivery &amp; updates
        </button>
      </div>
      <section
        id="needs-you-decisions-panel"
        role="tabpanel"
        aria-labelledby="needs-you-decisions-tab"
        tabIndex={0}
        hidden={props.activeTab !== "DECISIONS"}
      >
        {props.decisions}
      </section>
      <section
        id="needs-you-delivery-panel"
        role="tabpanel"
        aria-labelledby="needs-you-delivery-tab"
        tabIndex={0}
        hidden={props.activeTab !== "DELIVERY"}
      >
        {props.activeTab === "DELIVERY" || deliveryVisited
          ? props.delivery
          : <p className="needs-you-workspace-loading">Delivery history loads when you open this tab.</p>}
      </section>
    </div>
  );
}
