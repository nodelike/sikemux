use super::*;

impl Questions {
    /// Copies the pictures of the raise's evidence, as [`Self::keep_pictures`] copies choices'.
    pub(crate) fn keeps_picture(&self, path: &Path) -> bool {
        (self.pictures.as_deref()).is_some_and(|dir| crate::server::attachments::is_kept(dir, path))
    }

    /// Copies the picture each choice names, a path from `folder`, into the core's own folder,
    /// pointing the choice at the copy. Nothing is copied unless every picture can be.
    pub(super) fn keep_pictures(
        &self,
        folder: &str,
        choices: &mut [QuestionChoice],
    ) -> Result<(), String> {
        let given: Vec<std::path::PathBuf> = (choices.iter())
            .filter_map(|choice| choice.picture.as_deref())
            .map(|picture| picture_file(folder, picture))
            .collect::<Result<_, _>>()?;
        if given.is_empty() {
            return Ok(());
        }
        let dir = (self.pictures.as_ref()).ok_or("Sikemux has nowhere to keep pictures")?;
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("Sikemux could not keep the pictures: {error}"))?;
        let shown = choices.iter_mut().filter(|choice| choice.picture.is_some());
        for (choice, from) in shown.zip(given) {
            let extension = (from.extension()).map_or(String::new(), |extension| {
                extension.to_string_lossy().to_lowercase()
            });
            let to = dir.join(format!("{}.{extension}", uuid::Uuid::new_v4().simple()));
            std::fs::copy(&from, &to)
                .map_err(|error| format!("Sikemux could not keep {}: {error}", from.display()))?;
            choice.picture = Some(to.to_string_lossy().into_owned());
        }
        Ok(())
    }
}

/// The image file a choice's `picture` names, from `folder` when it is not a whole path.
pub(super) fn picture_file(folder: &str, picture: &str) -> Result<std::path::PathBuf, String> {
    let path = Path::new(folder).join(picture);
    let extension = (path.extension()).map(|extension| extension.to_string_lossy().to_lowercase());
    if !extension.is_some_and(|extension| PICTURE_TYPES.contains(&extension.as_str())) {
        return Err(format!(
            "picture {picture} is not a PNG, JPEG, GIF or WebP file"
        ));
    }
    match std::fs::metadata(&path) {
        Ok(file) if file.is_file() && file.len() <= MAX_PICTURE_BYTES => Ok(path),
        Ok(file) if file.is_file() => Err(format!("picture {picture} is over 20 MB")),
        _ => Err(format!("picture {picture} is not a file Sikemux can read")),
    }
}

/// Lists the pictures of the choices picked among the answer's files, copied to where the
/// chat's files are kept, so the answer shows what was picked once the question is gone.
pub(super) fn attach_picked_pictures(core: &Arc<Core>, answers: &mut [AnswerParams]) {
    let Some(dir) = core.config().attachment_dir.as_deref() else {
        return;
    };
    let shown: Vec<(usize, String)> = {
        let state = core.harness().questions.state.locked();
        (answers.iter().enumerate())
            .filter_map(|(at, given)| {
                let question = state.open.iter().find(|open| open.id == given.id)?;
                Some(
                    (given.choice.into_iter())
                        .filter_map(|ix| question.choices.get(ix)?.picture.clone())
                        .map(move |picture| (at, picture))
                        .collect::<Vec<_>>(),
                )
            })
            .flatten()
            .collect()
    };
    for (at, picture) in shown {
        let from = Path::new(&picture);
        let Some(name) = from.file_name() else {
            continue;
        };
        let to = dir.join(name);
        let copied = std::fs::create_dir_all(dir).and_then(|()| std::fs::copy(from, &to));
        if let (Ok(_), Some(answer)) = (copied, answers.get_mut(at)) {
            answer.paths.push(to.to_string_lossy().into_owned());
        }
    }
}
