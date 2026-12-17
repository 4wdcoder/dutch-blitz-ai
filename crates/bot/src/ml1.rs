//! `bot-ml1` inference policy (ticket 12).
//!
//! A loaded [`dutch_blitz_ml::PolicyArtifact`] encodes the public view once and
//! scores every action in [`crate::policy::candidates`]; the highest-scoring
//! action is submitted. Burn stays behind the artifact API: this crate only
//! sees protocol types and `Vec<f32>` scores.
//!
//! When the model is unavailable (missing artifact at startup, empty candidate
//! list, or a scoring error), the policy degrades to a configured fallback and
//! reports the reason once per run rather than once per poll.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use clap::ValueEnum;
use dutch_blitz_ml::{validate_compiled_normalization, PolicyArtifact};
use dutch_blitz_protocol::{GameAction, PublicGameView};
use thiserror::Error;

use crate::policy::{self, Observation, Policy};

/// Policy used when model inference cannot produce an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FallbackMode {
    /// Delegate to the mid policy (the default).
    Mid,
    /// Delegate to the simple policy.
    Simple,
    /// Return `None` and let the runner decide whether to poll again.
    None,
}

impl FallbackMode {
    /// Stable lowercase name used in diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mid => "mid",
            Self::Simple => "simple",
            Self::None => "none",
        }
    }
}

impl fmt::Display for FallbackMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Errors that prevent `bot-ml1` from starting with model inference.
#[derive(Debug, Error)]
pub enum Ml1Error {
    /// No `--model-dir` was supplied, so there is no artifact to load.
    #[error(
        "no policy artifact configured: pass --model-dir <dir> or --fallback <mid|simple|none>"
    )]
    MissingModelDir,
    /// The artifact could not be loaded or failed the loader's compatibility
    /// checks (schema version, dimensions, segment layout, normalization).
    #[error(transparent)]
    Artifact(#[from] dutch_blitz_ml::PolicyArtifactError),
}

/// The narrow scoring surface the policy needs. The production implementation
/// is [`PolicyArtifact`]; tests substitute a deterministic scorer so fallback
/// and argmax behavior can be checked without training a model.
trait CandidateScorer: fmt::Debug + Send + Sync {
    /// Return one finite score per input candidate, in input order.
    fn score(&self, view: &PublicGameView, candidates: &[GameAction]) -> Result<Vec<f32>, String>;
}

impl CandidateScorer for PolicyArtifact {
    fn score(&self, view: &PublicGameView, candidates: &[GameAction]) -> Result<Vec<f32>, String> {
        self.score_candidates(view, candidates)
            .map_err(|err| err.to_string())
    }
}

/// Policy used by `bot-ml1`.
///
/// Not `Clone`: the one-time fallback warning flag belongs to a single running
/// bot and must not be duplicated into a copy that would log it a second time.
#[derive(Debug)]
pub struct Ml1Policy {
    scorer: Option<Arc<dyn CandidateScorer>>,
    fallback: FallbackMode,
    warned: bool,
}

impl Ml1Policy {
    /// Load and validate the policy artifact in `model_dir`.
    ///
    /// `PolicyArtifact::load` checks the artifact/model versions, feature and
    /// candidate schema versions (segment layouts), state/candidate dimensions,
    /// and agreement between the artifact's embedded base and policy
    /// normalization. This startup path additionally compares the artifact's
    /// normalization with the state encoder compiled into this build via
    /// `dutch_blitz_ml::validate_compiled_normalization`; a mismatch is an
    /// actionable error, so an incompatible model never silently misplays.
    pub fn new(model_dir: Option<PathBuf>, fallback: FallbackMode) -> Result<Self, Ml1Error> {
        let dir = model_dir.ok_or(Ml1Error::MissingModelDir)?;
        let artifact = PolicyArtifact::load(&dir)?;
        validate_compiled_normalization(&artifact.manifest, &dir.join("manifest.json"))?;
        Ok(Self::from_artifact(artifact, fallback))
    }

    /// Build a model-driven policy from an already loaded artifact.
    #[must_use]
    pub fn from_artifact(artifact: PolicyArtifact, fallback: FallbackMode) -> Self {
        Self {
            scorer: Some(Arc::new(artifact)),
            fallback,
            warned: false,
        }
    }

    /// Build a policy that always uses the configured fallback.
    ///
    /// Used when the operator explicitly opts into running without a model.
    #[must_use]
    pub fn fallback_only(fallback: FallbackMode) -> Self {
        Self {
            scorer: None,
            fallback,
            warned: false,
        }
    }

    /// The fallback mode selected at startup.
    #[must_use]
    pub const fn fallback_mode(&self) -> FallbackMode {
        self.fallback
    }

    /// Whether a model artifact is available for inference.
    #[must_use]
    pub fn is_model_loaded(&self) -> bool {
        self.scorer.is_some()
    }

    #[cfg(test)]
    fn with_scorer(scorer: Arc<dyn CandidateScorer>, fallback: FallbackMode) -> Self {
        Self {
            scorer: Some(scorer),
            fallback,
            warned: false,
        }
    }

    /// Score every candidate and return the argmax action.
    ///
    /// The action list comes from [`crate::policy::candidates`] in the runner,
    /// so `candidates[i]` is the action whose score is `scores[i]`.
    fn model_decision(&self, obs: &Observation) -> Result<GameAction, String> {
        let scorer = self.scorer.as_deref().ok_or("no model artifact loaded")?;
        if obs.candidates.is_empty() {
            return Err("candidate list is empty".to_owned());
        }
        let actions: Vec<GameAction> = obs
            .candidates
            .iter()
            .map(|candidate| candidate.action.clone())
            .collect();
        let scores = scorer.score(&obs.view, &actions)?;
        if scores.len() != actions.len() || scores.iter().any(|score| !score.is_finite()) {
            return Err("model returned invalid scores (candidates rejected)".to_owned());
        }
        let mut best: Option<(usize, f32)> = None;
        for (index, &score) in scores.iter().enumerate() {
            if best.is_none_or(|(_, current)| score > current) {
                best = Some((index, score));
            }
        }
        best.and_then(|(index, _)| actions.get(index).cloned())
            .ok_or_else(|| "model returned no action".to_owned())
    }

    /// Apply the configured fallback, logging the triggering problem once.
    fn fallback_action(&mut self, obs: &Observation, reason: &str) -> Option<GameAction> {
        if !self.warned {
            eprintln!(
                "bot-ml1: {reason}; using {} fallback (reported once per run)",
                self.fallback
            );
            self.warned = true;
        }
        match self.fallback {
            FallbackMode::Mid => policy::mid::choose(obs),
            FallbackMode::Simple => policy::simple::choose(obs),
            FallbackMode::None => None,
        }
    }
}

impl Policy for Ml1Policy {
    fn choose(&mut self, obs: &Observation) -> Option<GameAction> {
        match self.model_decision(obs) {
            Ok(action) => Some(action),
            Err(reason) => self.fallback_action(obs, &reason),
        }
    }

    fn allow_post_to_post(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{self, Candidate, Observation};
    use dutch_blitz_protocol::{
        ActionSource, CardColor, DeckDesign, DutchPilesView, GameAction, GamePhase, PlayerView,
        PublicCard, PublicGameView,
    };

    #[derive(Debug)]
    enum FakeScores {
        Values(Vec<f32>),
        Error,
    }

    impl CandidateScorer for FakeScores {
        fn score(
            &self,
            _view: &PublicGameView,
            _candidates: &[GameAction],
        ) -> Result<Vec<f32>, String> {
            match self {
                Self::Values(values) => Ok(values.clone()),
                Self::Error => Err("synthetic inference failure".to_owned()),
            }
        }
    }

    fn observation() -> Observation {
        let mut view = PublicGameView::waiting("g-1", 75);
        view.phase = GamePhase::InProgress;
        view.round = 1;
        view.state_version = 1;
        view.dutch_piles = DutchPilesView::empty();
        let card = PublicCard {
            id: "p1:blue:1".to_string(),
            owner: "p1".to_string(),
            color: CardColor::Blue,
            number: 1,
        };
        view.players = vec![PlayerView {
            player_id: "p1".to_string(),
            name: "Alice".to_string(),
            seat: 0,
            deck_design: DeckDesign::Pump,
            post_piles: vec![vec![]],
            blitz_count: 5,
            blitz_top: Some(card.clone()),
            wood_count: 0,
            wood_top: None,
            hand_count: 3,
        }];
        let cands = policy::candidates("p1", &view, false);
        assert!(!cands.is_empty(), "fixture must offer a legal action");
        Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        }
    }

    fn candidate(action: GameAction) -> Candidate {
        Candidate {
            action,
            label: "test".to_owned(),
        }
    }

    #[test]
    fn missing_artifact_is_a_startup_error_not_a_panic() {
        assert!(matches!(
            Ml1Policy::new(None, FallbackMode::Mid),
            Err(Ml1Error::MissingModelDir)
        ));
        let err = Ml1Policy::new(
            Some(PathBuf::from("no-such-artifact-dir")),
            FallbackMode::Mid,
        )
        .expect_err("missing artifact must fail startup");
        assert!(
            err.to_string().contains("missing policy artifact")
                || err.to_string().contains("policy artifact I/O"),
            "error should name the artifact problem: {err}"
        );
    }

    #[test]
    fn fallback_modes_apply_the_configured_policy() {
        let obs = observation();
        let mut mid = Ml1Policy::fallback_only(FallbackMode::Mid);
        let mut simple = Ml1Policy::fallback_only(FallbackMode::Simple);
        let mut none = Ml1Policy::fallback_only(FallbackMode::None);
        assert_eq!(mid.choose(&obs), policy::mid::choose(&obs));
        assert_eq!(simple.choose(&obs), policy::simple::choose(&obs));
        assert!(none.choose(&obs).is_none());
    }

    #[test]
    fn empty_candidates_use_fallback_and_warn_once() {
        let mut obs = observation();
        obs.candidates.clear();
        let mut policy = Ml1Policy::fallback_only(FallbackMode::Mid);
        assert_eq!(policy.choose(&obs), policy::mid::choose(&obs));
        assert_eq!(policy.choose(&obs), policy::mid::choose(&obs));
        assert!(
            policy.warned,
            "fallback should leave a one-time warning flag"
        );
    }

    #[test]
    fn score_ordering_picks_the_highest_scoring_candidate() {
        let obs = observation();
        let candidates = vec![
            candidate(GameAction::DealWood),
            candidate(GameAction::RecycleHand),
            candidate(GameAction::MoveToPost {
                source: ActionSource::Blitz,
                card_id: "p1:blue:1".to_owned(),
                target_post: 0,
            }),
        ];
        let mut policy = Ml1Policy::with_scorer(
            Arc::new(FakeScores::Values(vec![0.1, 0.9, 0.4])),
            FallbackMode::None,
        );
        assert_eq!(
            policy.choose(&Observation { candidates, ..obs }),
            Some(GameAction::RecycleHand)
        );
    }

    #[test]
    fn ties_prefer_the_first_candidate() {
        let obs = observation();
        let candidates = vec![
            candidate(GameAction::DealWood),
            candidate(GameAction::RecycleHand),
        ];
        let mut policy = Ml1Policy::with_scorer(
            Arc::new(FakeScores::Values(vec![0.5, 0.5])),
            FallbackMode::None,
        );
        assert_eq!(
            policy.choose(&Observation { candidates, ..obs }),
            Some(GameAction::DealWood)
        );
    }

    #[test]
    fn inference_errors_fall_back_without_panicking() {
        let obs = observation();
        let mut policy = Ml1Policy::with_scorer(Arc::new(FakeScores::Error), FallbackMode::Simple);
        assert_eq!(policy.choose(&obs), policy::simple::choose(&obs));

        let mut none = Ml1Policy::with_scorer(Arc::new(FakeScores::Error), FallbackMode::None);
        assert!(none.choose(&obs).is_none());
    }

    #[test]
    fn malformed_scores_fall_back() {
        let obs = observation();
        let mut short =
            Ml1Policy::with_scorer(Arc::new(FakeScores::Values(vec![1.0])), FallbackMode::Mid);
        assert_eq!(short.choose(&obs), policy::mid::choose(&obs));

        let mut nan = Ml1Policy::with_scorer(
            Arc::new(FakeScores::Values(vec![f32::NAN; obs.candidates.len()])),
            FallbackMode::Mid,
        );
        assert_eq!(nan.choose(&obs), policy::mid::choose(&obs));
    }
}
