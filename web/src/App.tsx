import { lazy, Suspense } from "react";
import { BrowserRouter, Navigate, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { LazyMotion, MotionConfig, domAnimation } from "motion/react";
import { AppShell } from "./components/AppShell";
import OverviewPage from "./pages/OverviewPage";

const WorkflowsPage = lazy(() => import("./pages/WorkflowsPage"));
const WorkspacesPage = lazy(() => import("./pages/WorkspacesPage"));
const WorkerCardsPage = lazy(() => import("./pages/WorkerCardsPage"));
const TaskDetailPage = lazy(() => import("./pages/TaskDetailPage"));
const AnalyticsPage = lazy(() => import("./pages/AnalyticsPage"));
const ProvidersPage = lazy(() => import("./pages/ProvidersPage"));
const ApprovalsPage = lazy(() => import("./pages/ApprovalsPage"));
const WorkersPage = lazy(() => import("./pages/WorkersPage"));
const GovernancePage = lazy(() => import("./pages/GovernancePage"));
const MemoryPage = lazy(() => import("./pages/MemoryPage"));

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 2000,
      retry: 1,
    },
  },
});

function PageLoader() {
  return (
    <div className="flex h-48 items-center justify-center text-xs text-[#64748B]">
      Loading view...
    </div>
  );
}

export function App() {
  return (
    <QueryClientProvider client={queryClient}>
      <LazyMotion features={domAnimation} strict>
        <MotionConfig reducedMotion="user">
          <BrowserRouter>
            <Routes>
              <Route element={<AppShell />}>
                <Route path="/" element={<OverviewPage />} />
                <Route
                  path="/workflows"
                  element={
                    <Suspense fallback={<PageLoader />}>
                      <WorkflowsPage />
                    </Suspense>
                  }
                />
                <Route
                  path="/workspaces"
                  element={
                    <Suspense fallback={<PageLoader />}>
                      <WorkspacesPage />
                    </Suspense>
                  }
                />
                <Route
                  path="/worker-cards"
                  element={
                    <Suspense fallback={<PageLoader />}>
                      <WorkerCardsPage />
                    </Suspense>
                  }
                />
                <Route
                  path="/tasks/:taskId"
                  element={
                    <Suspense fallback={<PageLoader />}>
                      <TaskDetailPage />
                    </Suspense>
                  }
                />
                <Route
                  path="/analytics"
                  element={
                    <Suspense fallback={<PageLoader />}>
                      <AnalyticsPage />
                    </Suspense>
                  }
                />
                <Route
                  path="/providers"
                  element={
                    <Suspense fallback={<PageLoader />}>
                      <ProvidersPage />
                    </Suspense>
                  }
                />
                <Route
                  path="/approvals"
                  element={
                    <Suspense fallback={<PageLoader />}>
                      <ApprovalsPage />
                    </Suspense>
                  }
                />
                <Route
                  path="/workers"
                  element={
                    <Suspense fallback={<PageLoader />}>
                      <WorkersPage />
                    </Suspense>
                  }
                />
                <Route
                  path="/governance"
                  element={
                    <Suspense fallback={<PageLoader />}>
                      <GovernancePage />
                    </Suspense>
                  }
                />
                <Route
                  path="/memory"
                  element={
                    <Suspense fallback={<PageLoader />}>
                      <MemoryPage />
                    </Suspense>
                  }
                />
                <Route path="*" element={<Navigate to="/" replace />} />
              </Route>
            </Routes>
          </BrowserRouter>
        </MotionConfig>
      </LazyMotion>
    </QueryClientProvider>
  );
}

export default App;
