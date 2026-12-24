import type { Dispatch, MutableRefObject, RefObject, SetStateAction } from "react";
import { WorkbenchPanel, type WorkbenchResource } from "../workbench/WorkbenchPanel";
import {
  getWorkbenchDefaultWidth,
  getWorkbenchResizeTarget,
  WORKBENCH_WIDTH_STORAGE_KEY,
} from "../workbench/workbench-layout.ts";
import { SearchPalette } from "./SearchPalette";
import { LibraryNavigationDialog, type PendingLibraryNavigation } from "../resources/library-navigation";
import type { RecentItem } from "../recents/recents-model";
import type { Page } from "./navigation-registry";
import type {
  ConversationNavigationIntent,
  ResourceView,
  WorkspaceView,
} from "../app-view-types";

export interface AppWorkbenchColumnProps {
  selectedWorkspaceId: string;
  workbenchShown: boolean;
  workbenchNarrow: boolean;
  workbenchOpen: boolean;
  workbenchFullView: boolean;
  setWorkbenchFullView: Dispatch<SetStateAction<boolean>>;
  isDraggingWorkbench: boolean;
  setIsDraggingWorkbench: Dispatch<SetStateAction<boolean>>;
  workbenchContainerWidth: number;
  effectiveWorkbenchWidth: number;
  workbenchWidthBounds: { min: number; max: number };
  latestWorkbenchWidthRef: MutableRefObject<number>;
  setWorkbenchWidth: Dispatch<SetStateAction<number>>;
  setHasPreferredWorkbenchWidth: Dispatch<SetStateAction<boolean>>;
  workbenchPanelRef: RefObject<HTMLElement | null>;
  setWorkbenchHasActiveTab: Dispatch<SetStateAction<boolean>>;
  closeWorkbench: () => void;
  setWorkbenchLayoutByWorkspace: Dispatch<SetStateAction<Record<string, boolean>>>;
  workbenchLayoutKey: string;
  resources: ResourceView[];
  resourceNextCursor: string | null;
  resourcePageBusy: boolean;
  resourceBusy: boolean;
  resourceListFailed: boolean;
  previewResourceId: string | null;
  previewResourceRevisionId: string | null;
  resourcePreview: string | null;
  previewError: string | null;
  requestPageNavigation: (target: Page) => boolean;
  clearOpenedTask: () => void;
  loadMoreResources: () => void;
  refreshResources: () => void;
  previewResource: (resource: WorkbenchResource) => void;
  closePreview: () => void;
}

export function AppWorkbenchColumn({
  selectedWorkspaceId,
  workbenchShown,
  workbenchNarrow,
  workbenchOpen,
  workbenchFullView,
  setWorkbenchFullView,
  isDraggingWorkbench,
  setIsDraggingWorkbench,
  workbenchContainerWidth,
  effectiveWorkbenchWidth,
  workbenchWidthBounds,
  latestWorkbenchWidthRef,
  setWorkbenchWidth,
  setHasPreferredWorkbenchWidth,
  workbenchPanelRef,
  setWorkbenchHasActiveTab,
  closeWorkbench,
  setWorkbenchLayoutByWorkspace,
  workbenchLayoutKey,
  resources,
  resourceNextCursor,
  resourcePageBusy,
  resourceBusy,
  resourceListFailed,
  previewResourceId,
  previewResourceRevisionId,
  resourcePreview,
  previewError,
  requestPageNavigation,
  clearOpenedTask,
  loadMoreResources,
  refreshResources,
  previewResource,
  closePreview,
}: AppWorkbenchColumnProps) {
  return (
    <>
      {workbenchShown && !workbenchNarrow && !workbenchFullView && (
        <div
          className={`workbench-resizer ${isDraggingWorkbench ? "is-dragging" : ""}`}
          onMouseDown={(e) => {
            e.preventDefault();
            setIsDraggingWorkbench(true);
          }}
          onDoubleClick={() => {
            const defaultWidth = getWorkbenchDefaultWidth(workbenchContainerWidth);
            latestWorkbenchWidthRef.current = defaultWidth;
            setWorkbenchWidth(defaultWidth);
            setHasPreferredWorkbenchWidth(true);
            try { window.localStorage.setItem(WORKBENCH_WIDTH_STORAGE_KEY, String(defaultWidth)); } catch {}
          }}
          onKeyDown={event => {
            const nextWidth = getWorkbenchResizeTarget(event.key, effectiveWorkbenchWidth, workbenchContainerWidth, event.shiftKey);
            if (nextWidth === null) return;
            event.preventDefault();
            latestWorkbenchWidthRef.current = nextWidth;
            setWorkbenchWidth(nextWidth);
            setHasPreferredWorkbenchWidth(true);
            try { window.localStorage.setItem(WORKBENCH_WIDTH_STORAGE_KEY, String(nextWidth)); } catch {}
          }}
          title="Drag to resize side panel (Double-click to reset)"
          role="separator"
          aria-orientation="vertical"
          aria-label="Resize Conversation and side workspace"
          aria-valuemin={workbenchWidthBounds.min}
          aria-valuemax={workbenchWidthBounds.max}
          aria-valuenow={effectiveWorkbenchWidth}
          aria-valuetext={`${effectiveWorkbenchWidth} CSS pixels`}
          tabIndex={0}
        />
      )}
      {workbenchNarrow && workbenchOpen && (
        <button className="workbench-backdrop" type="button" tabIndex={-1} aria-label="Close side panel" onClick={() => closeWorkbench()} />
      )}
      {(workbenchShown || !workbenchNarrow) && (
        <WorkbenchPanel
          key={selectedWorkspaceId}
          panelRef={workbenchPanelRef}
          onActiveTabChange={setWorkbenchHasActiveTab}
          modal={workbenchNarrow}
          hidden={!workbenchShown}
          workspaceId={selectedWorkspaceId ?? ""}
          resources={resources}
          resourceNextCursor={resourceNextCursor}
          resourcePageBusy={resourcePageBusy}
          resourceBusy={resourceBusy}
          resourceListFailed={resourceListFailed}
          previewResourceId={previewResourceId}
          previewResourceRevisionId={previewResourceRevisionId}
          preview={resourcePreview}
          previewError={previewError}
          isFullView={workbenchFullView}
          onToggleFullView={() => setWorkbenchFullView(prev => !prev)}
          onClose={() => {
            if (workbenchNarrow) {
              closeWorkbench();
            } else {
              setWorkbenchLayoutByWorkspace(current => ({ ...current, [workbenchLayoutKey]: false }));
            }
          }}
          onOpenLibrary={() => requestPageNavigation("Library")}
          onOpenWork={() => { clearOpenedTask(); requestPageNavigation("Work"); }}
          onOpenSettings={() => requestPageNavigation("Settings")}
          onLoadMoreResources={loadMoreResources}
          onRefreshResources={refreshResources}
          onPreviewResource={previewResource}
          onClosePreview={closePreview}
        />
      )}
    </>
  );
}

export interface AppOverlaysProps {
  pendingLibraryNavigation: PendingLibraryNavigation<Page> | null;
  stayInLibrary: () => void;
  saveLibraryDraftBeforeNavigation: () => void;
  discardLibraryDraftAndNavigate: () => void;
  searchPaletteOpen: boolean;
  recentChats: RecentItem[];
  workspaces: WorkspaceView[];
  selectedWorkspaceId: string;
  needsYouOpenCount: number;
  needsYouOpenHasMore: boolean;
  closeSearchPalette: (restoreFocus?: boolean) => void;
  navigationOpen: boolean;
  closeNavigation: (restoreFocus?: boolean) => void;
  openRecentItem: (item: RecentItem) => Promise<void>;
  requestConversationNavigation: (intent: ConversationNavigationIntent) => boolean;
  requestPageNavigation: (target: Page) => boolean;
}

export function AppOverlays({
  pendingLibraryNavigation,
  stayInLibrary,
  saveLibraryDraftBeforeNavigation,
  discardLibraryDraftAndNavigate,
  searchPaletteOpen,
  recentChats,
  workspaces,
  selectedWorkspaceId,
  needsYouOpenCount,
  needsYouOpenHasMore,
  closeSearchPalette,
  navigationOpen,
  closeNavigation,
  openRecentItem,
  requestConversationNavigation,
  requestPageNavigation,
}: AppOverlaysProps) {
  return (
    <>
      <LibraryNavigationDialog
        pending={pendingLibraryNavigation}
        onStay={stayInLibrary}
        onSave={saveLibraryDraftBeforeNavigation}
        onDiscard={discardLibraryDraftAndNavigate}
      />
      {searchPaletteOpen && (
        <SearchPalette
          recentChats={recentChats}
          workspaces={workspaces}
          selectedWorkspaceId={selectedWorkspaceId}
          needsYouOpenCount={needsYouOpenCount}
          needsYouOpenHasMore={needsYouOpenHasMore}
          onClose={closeSearchPalette}
          onOpenRecentChat={item => {
            closeSearchPalette(false);
            if (navigationOpen) closeNavigation(false);
            void openRecentItem(item);
          }}
          onSelectWorkspace={workspaceId => {
            closeSearchPalette(false);
            const navigated = requestConversationNavigation({ kind: "OPEN_WORKSPACE", workspaceId });
            if (navigationOpen) closeNavigation(navigated);
          }}
          onNavigatePage={destination => {
            closeSearchPalette(false);
            const navigated = requestPageNavigation(destination);
            if (navigationOpen) closeNavigation(navigated);
          }}
        />
      )}
    </>
  );
}
