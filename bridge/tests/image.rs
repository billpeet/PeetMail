//! The Docker image builds the program that talks to Signal as the installers' build does.

#[test]
fn the_image_is_built_with_the_same_tools() {
    let lines = |text: &'static str| text.lines().skip_while(|l| !l.starts_with("FROM")).collect::<Vec<_>>();
    let wanted = lines(include_str!("../../signal-helper/Containerfile"));
    let image = lines(include_str!("../Dockerfile"));
    assert_eq!(image[0], format!("{} AS signal", wanted[0]));
    assert_eq!(image[1..wanted.len()], wanted[1..]);
    assert!(image.contains(&format!("{} AS bridge", wanted[0]).as_str()));
}
