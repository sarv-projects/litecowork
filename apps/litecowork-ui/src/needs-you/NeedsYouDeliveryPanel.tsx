import type { NotificationApi } from "../notifications/notification-api";
import { NotificationsPage } from "../notifications/NotificationsPage";

export function NeedsYouDeliveryPanel(props: {
  api: NotificationApi | null;
  workspaceId: string;
  operatorReady: boolean;
  onOpenSettings: () => void;
}) {
  if (!props.workspaceId) {
    return <section className="needs-you-delivery-unavailable"><h1>Delivery &amp; updates</h1><p>Select a Workspace to read its notification delivery history and policies.</p></section>;
  }
  if (!props.operatorReady) {
    return <section className="needs-you-delivery-unavailable"><h1>Delivery &amp; updates</h1><p>The local Runtime must be ready before delivery history can be checked. No empty history is inferred while it is unavailable.</p><button type="button" className="quiet-button" onClick={props.onOpenSettings}>Open Runtime settings</button></section>;
  }
  if (!props.api) {
    return <section className="needs-you-delivery-unavailable" role="alert"><h1>Delivery &amp; updates</h1><p>Notification history is unavailable in this view. No delivery state is inferred.</p></section>;
  }
  return <NotificationsPage api={props.api} workspaceId={props.workspaceId} heading="Delivery & updates" />;
}
