import { Suspense, lazy } from 'react';
import { Route, Routes } from 'react-router';
import { AppShell } from './components/AppShell.tsx';
import { Skeleton } from './components/ui/skeleton.tsx';
import { ToolCatalogPage } from './pages/ToolCatalogPage.tsx';

const HomePage = lazy(() =>
  import('./pages/HomePage.tsx').then((m) => ({ default: m.HomePage })),
);

const ToolPage = lazy(() =>
  import('./pages/ToolPage.tsx').then((m) => ({ default: m.ToolPage })),
);
const RecipeCatalogPage = lazy(() =>
  import('./pages/RecipePages.tsx').then((m) => ({ default: m.RecipeCatalogPage })),
);
const RecipePage = lazy(() =>
  import('./pages/RecipePages.tsx').then((m) => ({ default: m.RecipePage })),
);
const RecipeComposerPage = lazy(() =>
  import('./pages/RecipeComposerPage.tsx').then((m) => ({ default: m.RecipeComposerPage })),
);
const AgentsAboutPage = lazy(() =>
  import('./pages/AboutPages.tsx').then((m) => ({ default: m.AgentsAboutPage })),
);
const ConstitutionAboutPage = lazy(() =>
  import('./pages/AboutPages.tsx').then((m) => ({ default: m.ConstitutionAboutPage })),
);
const DecisionDetailPage = lazy(() =>
  import('./pages/AboutPages.tsx').then((m) => ({ default: m.DecisionDetailPage })),
);
const DecisionsIndexPage = lazy(() =>
  import('./pages/AboutPages.tsx').then((m) => ({ default: m.DecisionsIndexPage })),
);
const DifferentialAboutPage = lazy(() =>
  import('./pages/AboutPages.tsx').then((m) => ({ default: m.DifferentialAboutPage })),
);
const FormalVerificationAboutPage = lazy(() =>
  import('./pages/AboutPages.tsx').then((m) => ({ default: m.FormalVerificationAboutPage })),
);
const NotFoundPage = lazy(() =>
  import('./pages/AboutPages.tsx').then((m) => ({ default: m.NotFoundPage })),
);
const PrivacyAboutPage = lazy(() =>
  import('./pages/AboutPages.tsx').then((m) => ({ default: m.PrivacyAboutPage })),
);
const RoadmapAboutPage = lazy(() =>
  import('./pages/AboutPages.tsx').then((m) => ({ default: m.RoadmapAboutPage })),
);
const ValidationAboutPage = lazy(() =>
  import('./pages/AboutPages.tsx').then((m) => ({ default: m.ValidationAboutPage })),
);

function RouteFallback() {
  return (
    <div className="space-y-4" aria-busy="true">
      <p className="sr-only">Loading page module.</p>
      <Skeleton className="h-9 w-56" />
      <Skeleton className="h-5 w-full max-w-xl" />
      <Skeleton className="h-40 w-full" />
    </div>
  );
}

function withSuspense(element: React.ReactNode) {
  return <Suspense fallback={<RouteFallback />}>{element}</Suspense>;
}

export function App() {
  return (
    <Routes>
      <Route element={<AppShell />}>
        <Route path="/" element={withSuspense(<HomePage />)} />
        <Route path="/tools" element={<ToolCatalogPage />} />
        <Route path="/tools/:toolId" element={withSuspense(<ToolPage />)} />
        <Route path="/tools/:toolId/versions/:version" element={withSuspense(<ToolPage />)} />
        <Route path="/recipes" element={withSuspense(<RecipeCatalogPage />)} />
        <Route path="/recipes/composer" element={withSuspense(<RecipeComposerPage />)} />
        <Route path="/recipes/:recipeId" element={withSuspense(<RecipePage />)} />
        <Route path="/recipes/:recipeId/versions/:version" element={withSuspense(<RecipePage />)} />
        <Route path="/about/agents" element={withSuspense(<AgentsAboutPage />)} />
        <Route path="/about/roadmap" element={withSuspense(<RoadmapAboutPage />)} />
        <Route path="/about/decisions" element={withSuspense(<DecisionsIndexPage />)} />
        <Route path="/about/decisions/:slug" element={withSuspense(<DecisionDetailPage />)} />
        <Route path="/about/constitution" element={withSuspense(<ConstitutionAboutPage />)} />
        <Route path="/about/validation" element={withSuspense(<ValidationAboutPage />)} />
        <Route path="/about/validation/differential" element={withSuspense(<DifferentialAboutPage />)} />
        <Route path="/about/validation/formal" element={withSuspense(<FormalVerificationAboutPage />)} />
        <Route path="/about/privacy" element={withSuspense(<PrivacyAboutPage />)} />
        <Route path="*" element={withSuspense(<NotFoundPage />)} />
      </Route>
    </Routes>
  );
}
