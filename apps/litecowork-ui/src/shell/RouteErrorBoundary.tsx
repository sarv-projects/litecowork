import { Component, type ErrorInfo, type ReactNode } from "react";

type Props = {
  resetKey: string;
  children: ReactNode;
};

type State = {
  error: Error | null;
};

export class RouteErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(_error: Error, _info: ErrorInfo) {
    // Error is surfaced cleanly in the fallback UI; no silent swallowing.
  }

  componentDidUpdate(prevProps: Props) {
    if (prevProps.resetKey !== this.props.resetKey && this.state.error !== null) {
      this.setState({ error: null });
    }
  }

  render() {
    if (this.state.error) {
      return (
        <div className="page-content subpage-content" role="alert">
          <div className="eyebrow">VIEW ERROR</div>
          <h1>This screen could not be displayed</h1>
          <section className="subpage-panel empty-panel">
            <p>{this.state.error.message || "An unexpected rendering error occurred."}</p>
            <button
              className="text-button"
              type="button"
              onClick={() => this.setState({ error: null })}
            >
              Try again
            </button>
          </section>
        </div>
      );
    }
    return this.props.children;
  }
}
