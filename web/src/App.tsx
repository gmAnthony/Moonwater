import { Navigate, Route, Routes } from 'react-router';
import { AppShell } from './components/AppShell.tsx';
import {
  AgentsAboutPage,
  ConstitutionAboutPage,
  DecisionDetailPage,
  DecisionsIndexPage,
  DifferentialAboutPage,
  FormalVerificationAboutPage,
  NotFoundPage,
  PrivacyAboutPage,
  RoadmapAboutPage,
  ValidationAboutPage,
} from './pages/AboutPages.tsx';
import { RecipeComposerPage } from './pages/RecipeComposerPage.tsx';
import { RecipeCatalogPage, RecipePage } from './pages/RecipePages.tsx';
import { ToolCatalogPage } from './pages/ToolCatalogPage.tsx';
import { ToolPage } from './pages/ToolPage.tsx';

export function App() {
  return (
    <Routes>
      <Route element={<AppShell />}>
        <Route path="/" element={<Navigate to="/tools" replace />} />
        <Route path="/tools" element={<ToolCatalogPage />} />
        <Route path="/tools/:toolId" element={<ToolPage />} />
        <Route path="/tools/:toolId/versions/:version" element={<ToolPage />} />
        <Route path="/recipes" element={<RecipeCatalogPage />} />
        <Route path="/recipes/composer" element={<RecipeComposerPage />} />
        <Route path="/recipes/:recipeId" element={<RecipePage />} />
        <Route path="/recipes/:recipeId/versions/:version" element={<RecipePage />} />
        <Route path="/about/agents" element={<AgentsAboutPage />} />
        <Route path="/about/roadmap" element={<RoadmapAboutPage />} />
        <Route path="/about/decisions" element={<DecisionsIndexPage />} />
        <Route path="/about/decisions/:slug" element={<DecisionDetailPage />} />
        <Route path="/about/constitution" element={<ConstitutionAboutPage />} />
        <Route path="/about/validation" element={<ValidationAboutPage />} />
        <Route path="/about/validation/differential" element={<DifferentialAboutPage />} />
        <Route path="/about/validation/formal" element={<FormalVerificationAboutPage />} />
        <Route path="/about/privacy" element={<PrivacyAboutPage />} />
        <Route path="*" element={<NotFoundPage />} />
      </Route>
    </Routes>
  );
}
